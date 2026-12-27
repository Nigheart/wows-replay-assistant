import {createApp} from 'vue'
import Desk from './views/ReplayDesk.vue'
import {adaptManifestAndChunk} from './domain/adapter'
import {createLocalResolver,OFFICIAL_RESOLVER} from './domain/assets/resolver'
import './style.css'
import './theme/gate-library.css'
const token=document.querySelector('meta[name=session]').content
async function launch(){
 const key=location.hash.slice(1)
 const read=async kind=>{
 const res=await fetch('/api/result',{method:'POST',headers:{'Content-Type':'application/json','X-Session':token},body:JSON.stringify({hash:key,kind})})
 if(!res.ok)throw Error(await res.text())
 return res
 }
 const dataset=adaptManifestAndChunk(...await Promise.all(['manifest','chunk'].map(async k=>(await read(k)).json())))
 const resolver=createLocalResolver(new Map())
 for(const field of ['resolve','resolveTerrain','resolveShipClass','resolvePlaneType']){
   const own=resolver[field]
   resolver[field]=(...args)=>own(...args)??OFFICIAL_RESOLVER[field](...args)
 }
 const desk={kind:'local',filename:'本机回放',fileBytes:0,schemaVersion:1,packageId:key,createdAt:'',build:0,dataset,resolver,assetInventory:{total:0,terrain:0,rosterTypeIcons:0,shipSilhouettes:0,other:0},stats:{},dispose(){resolver.dispose()}}
 const back=()=>parent.postMessage('desk-back',location.origin)
 createApp(Desk,{desk,onBack:back}).mount('#app')
 parent.postMessage('desk-ready',location.origin)
}
launch().catch(e=>document.getElementById('app').textContent='无法打开本机复盘。'+String(e).slice(0,160))
