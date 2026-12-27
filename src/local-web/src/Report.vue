<script setup lang="ts">
import {computed,ref} from 'vue'
import {ArrowLeft,ChevronsUp,ChevronsDown} from 'lucide-vue-next'
import {party,catalog,tier,flag,hull,typeIcon,icon,terrain,clock,rank} from './game'
const {d}=defineProps<{d:any}>()
defineEmits(['back'])
const tab=ref(0),key=ref(d.fleet[d.own].key)
const self=d.fleet[d.own],player=computed(()=>d.fleet.find((p:any)=>p.key===key.value))
const teams=[true,false].map(home=>d.fleet.filter((p:any)=>(p.team===self.team)===home).sort((a:any,b:any)=>(b.xp??-1)-(a.xp??-1)))
const labels:Record<string,string>={main_caliber_penetration:'击穿',main_caliber_over_penetration:'过穿',main_caliber_no_penetration:'未击穿',main_caliber_ricochet:'跳弹',frag:'已摧毁',assist:'协助摧毁',main_caliber:'主炮命中',secondary_caliber:'副炮命中',burn:'使敌舰起火',crit:'瘫痪',detected:'已发现',plane:'击落飞机',splane:'战斗机击落',citadel:'命中装甲区',torpedo:'鱼雷命中',flood:'使敌舰进水',base_capture:'占领',base_capture_assist:'协助占领',base_defense:'防御',bomb:'炸弹命中',dbomb:'深水炸弹命中',rocket:'火箭弹命中',acoustic_hit:'声呐命中',drop:'空投命中',suppressed:'压制',mine:'水雷命中'}
const num=(v:any)=>v==null?'—':v.toLocaleString('zh-CN')
const metrics=computed(()=>{const p=player.value;return [[icon('damage'),'造成伤害',p.dmg],[icon('icon_stat_frag'),'击沉',p.kills],[icon('icon_stat_exp'),'基础经验',p.xp],[icon('potential_damage'),'潜在伤害',p.potential],['/game/ribbon-icons/ribbon_detected.png','侦察伤害',p.spot],[icon('icon_stat_avia'),'击落飞机勋带',p.ribbons.plane]]})
const major=['frag','assist','plane','splane','crit','citadel','base_capture','base_capture_assist','base_defense','burn','flood','detected','torpedo','bomb','rocket','dbomb','secondary_caliber','main_caliber','mine','acoustic_hit','acid','building_kill','dbomb_mine','demining_mine','demining_minefield','demining','drop','missile','phaser_laser','shield','suppressed','wave']
Object.assign(labels,{bulge:'命中防雷带',dbomb_full_damage:'深弹直接命中',dbomb_partial_damage:'深弹溅射',bomb_bulge:'炸弹命中防雷带',rocket_bulge:'火箭弹命中防雷带',acoustic_hit_vehicle_new:'首次命中',acoustic_hit_vehicle_curr:'再次命中',acoustic_hit_vehicle_block:'声呐受阻',shield_hit:'击中护盾',shield_removed:'移除护盾',building_kill:'摧毁设施',suppressed:'压制',demining:'扫雷',demining_mine:'摧毁水雷',demining_minefield:'清除雷区'})
for(const [a,n] of [['bomb','炸弹'],['rocket','火箭弹']])for(const k of ['no_penetration','over_penetration','penetration','ricochet'])labels[a+'_'+k]=n+labels['main_caliber_'+k]
const ribbons=computed(()=>{
 const keys=Object.keys(self.ribbons)
 return [major.filter(k=>keys.includes(k)),keys.filter(k=>!major.includes(k))]
})
const sum=(o:any)=>Object.values<number>(o||{}).reduce((a,b)=>a+b,0)
const cards=computed(()=>{const p=player.value;return d.fleet.filter((r:any)=>r.team!==p.team).map((r:any)=>({r,out:p.targets[r.key],inc:r.targets[p.key]})).filter((c:any)=>c.out||c.inc).sort((a:any,b:any)=>sum(b.out)+sum(b.inc)-sum(a.out)-sum(a.inc))})
</script>
<template>
<article :style="{'--sea':terrain(d)?'url('+terrain(d)+')':'none'}">
<div class="reportNav">
<button @click="$emit('back')"><ArrowLeft/>回放库</button>
<button v-for="(t,i) in ['个人战绩','双方战绩','详细战绩与收益','伤害交互']" :key="i" :class="{on:i===tab}" @click="tab=i;if(i===0)key=self.key">{{t}}</button>
<select v-if="tab>1" v-model="key"><option v-for="p in d.fleet" :key="p.key" :value="p.key">{{tier(p.ship?.tier)}} {{p.ship?.name}}　{{p.name}}</option></select>
</div>
<div class="banner" :class="{compact:tab}">
<div><h1 :class="{loss:d.result==='失败'}">{{d.result||'战果未知'}}</h1><div class="by"><span>{{self.name}}</span><img v-if="self.ship?.nation" class="flag" :src="flag(self.ship)" alt=""><b><span class="grade">{{tier(self.ship?.tier)}}</span><img class="kind" v-if="self.ship?.kind" :src="typeIcon(self.ship)" alt="">{{self.ship?.name}}</b></div></div>
<img v-if="!tab&&self.ship?.key" class="largeHull" :src="hull(self.ship)" alt="">
<div><b>{{d.map}}　{{d.mode}}</b><p>{{d.stamp?.slice(0,16)}}　{{clock(d.duration)}}</p></div></div>
<template v-if="!tab">
<h2>在战斗中获得</h2>
<div class="earn"><div v-if="d.economy"><b>{{num(d.economy.initial)}} <img :src="icon('icon_credits')" alt=""></b><small>初始银币</small></div>
<div><b>{{num(self.xp)}} <img :src="icon('icon_stat_exp')" alt=""></b><small>基础经验</small></div>
<div class="place" v-if="rank(d)"><b>第 {{rank(d)}} 名</b><small>队内排名</small></div>
<div class="award" v-for="v in self.badges" :key="v"><img v-if="catalog.badges[v]" :src="'/game/achievement-icons/icon_achievement_'+catalog.badges[v]+'.png'" alt=""><small>{{v}}</small></div></div>
<h2>战斗表现</h2>
<div class="ribbons"><div class="total">{{num(self.dmg)}}<small>造成伤害</small></div>
<div class="ribbon" v-for="k in ribbons[0]" :key="k"><div><img :src="'/game/ribbon-icons/ribbon_'+k+'.png'" :alt="labels[k]||k"><b>×{{self.ribbons[k]}}</b></div><small>{{labels[k]||k}}</small></div></div>
<template v-if="ribbons[1].length"><h3>命中明细</h3>
<div class="ribbons sub"><div class="ribbon" v-for="k in ribbons[1]" :key="k"><div><img :src="'/game/ribbon-icons/subribbons/subribbon_'+k+'.png'" :alt="labels[k]||k"><b>×{{self.ribbons[k]}}</b></div><small>{{labels[k]||k}}</small></div></div></template>
</template>
<template v-if="tab===1"><div class="teams"><div v-for="(team,i) in teams" :key="i" :class="{away:i===1}">
<div class="line"><b>{{i?'敌方团队':'我的团队'}}</b><span aria-hidden="true"></span><img :src="icon('icon_stat_frag')" title="击沉"><img :src="icon('icon_stat_avia')" title="击落飞机勋带"><img :src="icon('icon_stat_exp')" title="基础经验"></div>
<button class="line" v-for="p in team" :key="p.key" :class="{me:p.key===self.key}" @click="key=p.key;tab=2"><span :title="p.name"><small v-if="p.group" class="squad">{{p.party?party(p.party):'组队'}}</small> {{p.name}}</span><span class="playerShip" :title="p.ship?.name"><img v-if="p.ship?.key" :src="hull(p.ship)" alt="" class="shadow"> <span class="grade">{{tier(p.ship?.tier)}}</span><img class="kind" v-if="p.ship?.kind" :src="typeIcon(p.ship)" alt=""><span>{{p.ship?.name}}</span></span><span>{{p.kills?num(p.kills):''}}</span><span>{{p.ribbons.plane?num(p.ribbons.plane):''}}</span><b>{{num(p.xp)}}</b></button>
</div></div><p>按基础经验排名，点击玩家查看详细战绩。</p></template>
<template v-if="tab===2"><h2><img v-if="player.ship?.nation" :src="flag(player.ship)" class="flag" alt=""><span class="grade">{{tier(player.ship?.tier)}}</span><img class="kind" v-if="player.ship?.kind" :src="typeIcon(player.ship)" alt="">{{player.ship?.name}}　{{player.name}}</h2>
<div class="cards"><section v-for="[src,title,n] in metrics" :key="title"><img :src="src" alt="">{{title}}<strong>{{num(n)}}</strong></section></div>
<h2>经济收益</h2><div class="cards" v-if="player.key===self.key&&d.economy"><section v-for="(label,id) in {initial:'初始银币',repair:'维护费用',ammo:'弹药补给'}" :key="id"><img :src="icon('icon_credits')" alt="">{{label}}<strong>{{num(d.economy[id])}}</strong></section></div><p v-else>该玩家没有可读取的个人经济数据。</p>
<button @click="tab=3">查看伤害交互</button></template>
<p v-if="tab===3&&!d.shipDamageOnly">旧战报可能包含对飞机的伤害。请恢复回放原档或备份后重新生成摘要。</p><template v-else-if="tab===3"><h2><span class="grade">{{tier(player.ship?.tier)}}</span><img class="kind" v-if="player.ship?.kind" :src="typeIcon(player.ship)" alt="">{{player.ship?.name}} 对阵敌舰</h2><p>按双方伤害合计排序。未记录的方向用横线表示。</p>
<div class="cards"><section v-for="c in cards" :key="c.r.key"><img v-if="c.r.ship?.key" class="silhouette" :src="hull(c.r.ship)" alt=""><b><span class="grade">{{tier(c.r.ship?.tier)}}</span><img class="kind" v-if="c.r.ship?.kind" :src="typeIcon(c.r.ship)" alt="">{{c.r.ship?.name}}</b>　<small>{{c.r.name}}</small>
<div v-for="(part,i) in [c.out,c.inc]" :key="i" :class="i?'loss':'plus'"><component :is="i?ChevronsDown:ChevronsUp"/>{{i?'承伤':'输出'}}　<b>{{part?num(sum(part)):'—'}}</b><div v-if="part" class="scale" :style="{width:100*sum(part)/Math.max(1,...cards.map((x:any)=>Math.max(sum(x.out),sum(x.inc))))+'%'}"></div><small><span v-for="(n,k) in part" :key="k">{{k}} {{num(n)}}　</span></small></div></section></div><p v-if="!cards.length">没有可展示的逐舰交互。</p></template>
</article></template>
<style scoped>
article{position:fixed;inset:0;z-index:9;overflow:auto;padding:20px 5vw 64px;background:#0a1c26;color:#ecf5f9;font-size:15px}
article:before,article:after{content:"";position:fixed;inset:0;pointer-events:none;z-index:-1}
article:before{background:linear-gradient(130deg,#102d3e,#091e2e);opacity:.56}
article:after{background:linear-gradient(90deg,#091e27fa 3%,#0a20328c 70%,#0d213449),linear-gradient(#0f283a77,#0c2133c9 65%,#09192a 100%),var(--sea) right 36%/65vw auto no-repeat}
.reportNav,.banner,.earn,.by,.ribbons{display:flex;align-items:center;gap:16px}
.reportNav{border-bottom:1px solid #adcfe443;gap:6px;flex-wrap:wrap;margin-bottom:16px}
.reportNav select{width:auto;flex:none;margin-left:auto;max-width:30vw;margin-bottom:5px}
.reportNav button{background:none;border:none;border-bottom:3px solid transparent;border-radius:0;padding:12px 18px;color:#bed2df}
.reportNav button:first-child{padding-left:0;margin-right:20px}
.reportNav .on,.reportNav button:hover{border-color:var(--mint);color:var(--mint)}
.banner{justify-content:space-between;min-height:180px;margin:20px 0}
.banner>div+div,.banner>div:last-child{text-align:right}.banner b{font-size:18px}
h1{font:800 68px/1.2 "Microsoft YaHei";color:#ffcf6d;margin:0 0 12px;text-shadow:0 3px 9px #071a26}
.by{color:#eac980;gap:12px}.by span{color:#daebf1}
.largeHull{width:33%;height:120px;object-fit:contain;filter:brightness(0) invert(.86) sepia(.12) drop-shadow(0 2px 5px #031323);opacity:.8}
.compact{min-height:60px;margin:8px 0 15px}.compact h1{font-size:30px;margin:0}
.flag{width:29px;vertical-align:middle;margin-right:7px}
h2{font-size:18px;color:#c2d9e4;margin:25px 0 12px}h3{color:#b5cdd9;font-size:15px;margin:25px 0 10px}
svg{width:18px;height:18px;vertical-align:middle;margin-right:6px}
.earn{flex-wrap:wrap;gap:36px}.earn b,.total{font-size:36px;font-weight:650}.earn b img{width:33px;height:33px;object-fit:contain;vertical-align:middle}
small{display:block;font-size:13px;color:#b6ccd7;font-weight:400}.earn .award,.ribbon{text-align:center}.award img{height:58px;width:58px;object-fit:contain}.place b{color:#ffcf76}
.ribbons{flex-wrap:wrap;gap:15px}.ribbon{width:128px}.ribbon div{position:relative}.ribbon img{display:block;width:100%;height:50px;object-fit:contain;filter:drop-shadow(0 2px 3px #0005)}
.ribbon b{position:absolute;right:6px;bottom:4px;text-shadow:1px 1px 3px #000,-1px -1px 2px #000}
.ribbon small{margin-top:5px}.sub .ribbon{width:92px}.sub img{height:46px}.sub .ribbon b{right:4px;bottom:0;padding:1px 5px;font-size:12px}
.teams{display:grid;grid-template-columns:1fr 1fr;gap:4px;min-width:960px}
.line{width:100%;border:0;border-radius:0;display:grid;align-items:center;grid-template-columns:minmax(0,1fr) minmax(0,1.4fr) 28px 28px 54px;font-size:14px;text-align:left;padding:0 12px;gap:9px;height:clamp(33px,4.7vh,49px);background:#112835b5}.line:first-child{background:#236965}.away .line{direction:rtl;text-align:right}.away .line:first-child{background:#834747}.line>*{direction:ltr;text-overflow:ellipsis;overflow:hidden;white-space:nowrap}.line img{width:21px;height:20px;object-fit:contain;vertical-align:middle}.line img.shadow{width:42%;height:28px;margin:0 5px;filter:brightness(0) invert(.86) sepia(.12) drop-shadow(0 2px 5px #031323)}.away .shadow{float:right;transform:scaleX(-1)}.line:nth-child(even){background:#91b9d02b}.line:hover{background:#416271}.me{color:#ffd978;background:#d9b05f25!important}
.cards{display:grid;grid-template-columns:repeat(3,minmax(265px,1fr));gap:12px;margin:16px 0}.cards section{margin:0;background:#0d2031c9;border-color:#345060}.cards strong{color:#eff7ff;display:block;font-size:28px;margin-top:10px}.cards img{height:26px;width:36px;object-fit:contain;margin-right:10px;vertical-align:middle}.plus,.cards .loss{margin-top:12px}.loss{color:#ff998c}.plus{color:var(--mint)}.cards small{margin-top:5px}
@media(max-height:800px){.banner:not(.compact){min-height:134px;margin:12px 0}h1{font-size:56px}h2{margin-top:15px}.earn b,.total{font-size:30px}}
.cards img.silhouette{float:right;width:34%;height:40px;filter:brightness(0) invert(.8);opacity:.7;margin:0}
.scale{display:block;height:3px;border-radius:3px;background:currentColor;margin-top:6px;opacity:.78}
.line{grid-template-columns:minmax(0,1fr) minmax(0,1.78fr) 26px 26px 50px;gap:6px}
.line .playerShip{display:flex;align-items:center;gap:4px}
.line .playerShip>span:last-child{overflow:hidden;text-overflow:ellipsis}
.line img.shadow{width:46%;height:36px;margin:0;flex:none}
.away .playerShip{flex-direction:row-reverse}
article img.kind{width:20px;height:17px;object-fit:contain;vertical-align:middle;margin:0 5px 0 0}
.line img.kind{margin:0}
.line .squad{display:inline-block;background:#24444a;color:#b0e7d8;border-radius:3px;margin-right:4px;padding:2px 3px;font-size:11px}
</style>
