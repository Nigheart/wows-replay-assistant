import {ref} from 'vue'
export const catalog=ref<{maps:Record<string,string>,ships?:Record<string,string[]>,badges:Record<string,string>}>({maps:{},badges:{}})
export const nations:Record<string,string>={Japan:'日本',USA:'美国',Russia:'苏联',Germany:'德国',Italy:'意大利',France:'法国',United_Kingdom:'英国',Spain:'西班牙',Europe:'欧洲',Pan_Asia:'泛亚',Commonwealth:'英联邦',Netherlands:'荷兰',Pan_America:'泛美',Events:'活动'}
export const classes:Record<string,string>={Cruiser:'巡洋舰',Battleship:'战列舰',Destroyer:'驱逐舰',AirCarrier:'航空母舰',Submarine:'潜艇',Auxiliary:'辅助舰'}
export const modes:Record<string,string>={'随机战':'RandomBattle','联合作战':'CooperativeBattle','排位战':'RankedBattle','军团战':'ClanBattle','对决':'BrawlBattle'}
export const tier=(v:number)=>['','Ⅰ','Ⅱ','Ⅲ','Ⅳ','Ⅴ','Ⅵ','Ⅶ','Ⅷ','Ⅸ','Ⅹ','★'][v]||v||''
export const num=(v:any)=>v==null?'—':v.toLocaleString('zh-CN')
export const clock=(n:number)=>n==null?'—':Math.floor(n/60)+':'+String(n%60).padStart(2,'0')
export const icon=(file:string)=>'/game/stats/'+file+'.png'
export const flag=(s:any)=>'/game/flags/flag_'+s.nation+'.png'
export const hull=(s:any)=>'/game/ship-silhouettes/'+s.key+'.png'
export const typeIcon=(s:any)=>'/game/roster-type-icons/'+s.kind.toLowerCase()+'.png'
export function versionUnavailable(packs:{missing?:number[],listed?:number[]|null},id:number){
 if(packs.missing?.includes(id))return '此版本无法解析'
 return packs.listed&&!packs.listed.includes(id)?'上游未收录':''
}

export function terrain(info:any){
 const id=info.mapKey?.split('/').pop()||catalog.value.maps[info.map]
 return id&&/^[a-zA-Z0-9_-]+$/.test(id)?'/game/terrain/'+id+'.png':''
}
export function rank(info:any,p:any=info.fleet?.[info.own]){
 if(info.rank&&p===info.fleet?.[info.own])return info.rank
 if(!p||p.xp==null)return null
 const team=info.fleet.filter((x:any)=>x.team===p.team)
 return team.every((x:any)=>x.xp!=null)?1+team.filter((x:any)=>x.xp>p.xp).length:null
}

export function party(n:number){return ['未知','单人','两轮车','三轮车'][n]|| (n?n+' 人组队':'未知')}
