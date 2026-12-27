<script setup lang="ts">
import { onMounted, onUnmounted, ref, watch } from 'vue'
import { GENERIC_HULL_PATH } from '../domain/shipSilhouette'
import { opaqueRectangle, type ArrivalGeometry } from '../domain/arrivalGeometry'
const props = defineProps<{ src?: string; running: boolean; reducedMotion: boolean; hiddenShip: boolean }>()
const emit = defineEmits<{ geometry: [value: ArrivalGeometry] }>()
const depth = ref(24)
const guide = ref(false)
const canvas = ref<HTMLCanvasElement | null>(null)
let raster: HTMLCanvasElement | undefined
let aspect = 5.2
let bodyDepth = .25
let imageEpoch = 0
let animation = 0
let observer: ResizeObserver | undefined
let clock = 0
let last = 0
let width = 0
let height = 0
const seed = (n: number) => { const v = Math.sin(n * 127.1 + 31.7) * 43758.5453; return v - Math.floor(v) }
const mix = (a: number, b: number, t: number) => a + (b - a) * t

let forceFallback = false
async function loadFallback(epoch: number) { if(epoch!==imageEpoch)return; forceFallback=true; await loadShip(); forceFallback=false }
async function loadShip() {
  const epoch = ++imageEpoch
  const original = document.createElement('canvas')
  if (props.src && !forceFallback) {
    const image = new Image()
    image.src = props.src!
    try { await Promise.race([image.decode(),new Promise((_,reject)=>setTimeout(()=>reject(new Error("timeout")),1600))]) } catch { if (epoch === imageEpoch) { await loadFallback(epoch) }; return }
    if (epoch !== imageEpoch) return
    original.width = image.naturalWidth; original.height = image.naturalHeight
    original.getContext('2d')!.drawImage(image, 0, 0)
  } else {
    raster=undefined; return
  }
  const source = original.getContext('2d')!
  const pixels = source.getImageData(0, 0, original.width, original.height)
  let x0=original.width, y0=original.height, x1=0, y1=0
  for (let y=0; y<original.height; y++) for (let x=0; x<original.width; x++) {
    const i=(y*original.width+x)*4
    if (pixels.data[i+3]>24) { x0=Math.min(x0,x); x1=Math.max(x1,x); y0=Math.min(y0,y); y1=Math.max(y1,y); pixels.data[i+3]=255 }
    else pixels.data[i+3]=0
  }
  if (x1<=x0 || y1<=y0) return
  source.putImageData(pixels,0,0)
  const crop=document.createElement('canvas'); crop.width=x1-x0+1; crop.height=y1-y0+1
  const c=crop.getContext('2d')!
  c.drawImage(original,x0,y0,crop.width,crop.height,0,0,crop.width,crop.height)
  // 以横向连续的主船体宽度识别甲板，不把中部桅杆计入主船体高度。
  let deck=y1
  for(let y=y0;y<=y1;y++) {
    let solid=0
    for(let x=x0;x<=x1;x++) if(pixels.data[(y*original.width+x)*4+3]>0) solid++
    if(solid/(x1-x0+1)>.7) { deck=y; break }
  }
  bodyDepth=Math.min(.42,Math.max(.13,(y1-deck+1)/crop.height))
  c.globalCompositeOperation='source-in'; c.fillStyle='#a8beb6'; c.fillRect(0,0,crop.width,crop.height)
  raster=crop; aspect=crop.width/crop.height
  resize()
}
watch(() => props.src, loadShip)

function draw() {
  const c=canvas.value?.getContext('2d')
  if(!c||!width||!height||!raster) return
  const dpr=Math.min(devicePixelRatio||1,2)
  c.setTransform(dpr,0,0,dpr,0,0); c.clearRect(0,0,width,height)
  const sw=Math.min(width*.5,860), sh=sw/aspect
  const left=width*.54-sw*.5, keel=height*.48
  const draft=sh*bodyDepth*depth.value/100
  const y=keel-draft, bow=left+sw, tail=left-sw*.52
  const unit=sw/800, t=clock
  if (!props.hiddenShip) c.drawImage(raster,left,keel-sh,sw,sh)
  // 水下船底仍可辨认，但比水上部分明显暗，水线始终在船底之上。
  if (!props.hiddenShip) { c.save(); c.beginPath(); c.rect(left,y,sw,sh); c.clip()
  c.globalAlpha=.9; c.globalCompositeOperation='source-atop'
  c.fillStyle='#102a32'; c.fillRect(left,y,sw,sh); c.restore() }
  // 局部海水平面，宽尾流以软边融入背景，不用横贯页面的海平线。
  c.save(); c.translate(left+sw*.35,y+12*unit); c.scale(sw*.88,37*unit)
  const sea=c.createRadialGradient(0,0,.05,0,0,1)
  sea.addColorStop(0,'rgba(52,110,112,.17)'); sea.addColorStop(1,'rgba(30,70,78,0)')
  c.fillStyle=sea; c.beginPath(); c.arc(0,0,1,0,Math.PI*2); c.fill(); c.restore()

  // 两层有宽度的连续尾流；轮廓缓缓涌动，泡沫整体向后流动。
  const wake=c.createLinearGradient(tail,0,left+45*unit,0)
  wake.addColorStop(0,'rgba(81,157,151,0)'); wake.addColorStop(.45,'rgba(81,157,151,.10)'); wake.addColorStop(1,'rgba(105,185,169,.34)')
  c.fillStyle=wake
  c.beginPath(); c.moveTo(left+26*unit,y+2*unit)
  c.bezierCurveTo(left-65*unit,y+3*unit,tail+100*unit,y-14*unit,tail,y-15*unit)
  c.lineTo(tail,y+31*unit)
  c.bezierCurveTo(tail+100*unit,y+29*unit,left-55*unit,y+11*unit,left+26*unit,y+5*unit); c.fill()
  // 贴舷水带：柔和海绿的水量与狭窄灰白浪缘组成连续形状。
  c.beginPath(); c.moveTo(left+8*unit,y+3*unit)
  c.bezierCurveTo(left+sw*.28,y+5*unit,bow-sw*.18,y+9*unit,bow-12*unit,y-4*unit)
  c.quadraticCurveTo(bow+8*unit,y-15*unit,bow+14*unit,y+1*unit)
  c.bezierCurveTo(bow-45*unit,y+15*unit,left+sw*.28,y+12*unit,left+8*unit,y+7*unit)
  c.closePath(); c.fillStyle='rgba(78,151,148,.29)'; c.fill()
  // 舰艏处压紧的浪肩；峰顶位置稳定，局部卷动，不整块上下跳。
  const pulse=Math.sin(t*3.4)*1.8*unit
  c.beginPath(); c.moveTo(bow-66*unit,y+7*unit)
  c.bezierCurveTo(bow-28*unit,y+4*unit,bow-10*unit,y-5*unit,bow+4*unit,y-13*unit+pulse)
  c.bezierCurveTo(bow+8*unit,y-4*unit,bow+15*unit,y+1*unit,bow+34*unit,y+8*unit)
  c.quadraticCurveTo(bow-12*unit,y+12*unit,bow-66*unit,y+7*unit)
  c.fillStyle='rgba(118,190,175,.43)'; c.fill()
  c.beginPath(); c.moveTo(bow-45*unit,y+5*unit)
  c.bezierCurveTo(bow-20*unit,y+2*unit,bow-8*unit,y-7*unit,bow+4*unit,y-13*unit+pulse)
  c.quadraticCurveTo(bow+8*unit,y-5*unit,bow+18*unit,y+2*unit)
  c.strokeStyle='rgba(205,229,211,.68)'; c.lineWidth=1.5*unit; c.stroke()

  // 每段短泡沫具有自身长度和相位；按水流方向连接，不随机在舰身喷散。
  for(let i=0;i<95;i++) {
    const p=(seed(i+9)+t*(.17+seed(i+140)*.045))%1
    const x=mix(bow-9*unit,tail,p)
    const aft=Math.max(0,(left-x)/Math.max(1,left-tail))
    const lane=seed(i+71)*2-1
    const offset=lane*(2+aft*17)*unit+Math.sin(p*13+t*1.2+lane)*unit
    const fy=y+4*unit+offset
    const fade=Math.sin(Math.PI*p)*(.14+.31*(1-aft))
    c.strokeStyle=`rgba(177,216,198,${fade})`; c.lineWidth=(.6+seed(i+112)*.85)*unit
    c.beginPath(); c.moveTo(x,fy); c.quadraticCurveTo(x-4*unit,fy+unit,x-(3+seed(i+34)*14)*unit,fy+Math.sin(i+t)*unit); c.stroke()
  }
  // 艏部破碎浪尖很短、贴着浪肩向后落下，避免粒子盖住大片船身。
  for(let i=0;i<24;i++) {
    const p=(seed(i+410)+t*.7)%1
    const x=bow+4*unit-p*(30+seed(i+231)*34)*unit
    const fy=y-10*unit*(1-p)*(1-p)+p*7*unit
    c.fillStyle=`rgba(217,232,211,${Math.sin(p*Math.PI)*.55})`
    c.beginPath(); c.ellipse(x,fy,(.7+seed(i+330)*1.5)*unit,.65*unit,0,0,Math.PI*2); c.fill()
  }
  if(guide.value) {
    c.setLineDash([5,5]); c.strokeStyle='#c2924d'; c.lineWidth=1
    c.beginPath(); c.moveTo(left-30,y); c.lineTo(bow+55,y); c.stroke(); c.setLineDash([])
    c.fillStyle='#c2924d'; c.font='11px sans-serif'; c.fillText('水线',bow+62,y+4)
    c.strokeStyle='rgba(164,185,178,.4)'; c.beginPath(); c.moveTo(left+sw*.5,keel); c.lineTo(left+sw*.5+70,keel); c.stroke()
    c.fillStyle='#91a8a3'; c.fillText('原船底',left+sw*.5+75,keel+4)
  }
}
function tick(now:number) {
  if(last&&props.running&&!props.reducedMotion) clock+=Math.min((now-last)/1000,.05)
  last=now; if(!props.hiddenShip) draw(); animation=requestAnimationFrame(tick)
}
function resize() {
  if(!canvas.value) return
  const r=canvas.value.getBoundingClientRect(); width=r.width; height=r.height
  const dpr=Math.min(devicePixelRatio||1,2)
  canvas.value.width=Math.round(width*dpr); canvas.value.height=Math.round(height*dpr); draw()
  if (raster) {
    const sw=Math.min(width*.5,860), sh=sw/aspect, left=width*.54-sw*.5, keel=height*.48
    const visibleHeight=Math.max(1,Math.floor(raster.height*(1-bodyDepth*depth.value/100)))
    const mask=document.createElement('canvas'); mask.width=raster.width; mask.height=visibleHeight
    const context=mask.getContext('2d')!; context.drawImage(raster,0,0)
    const inside=opaqueRectangle(context.getImageData(0,0,mask.width,mask.height).data,mask.width,mask.height)
    context.globalCompositeOperation='source-in';context.fillStyle='#000';context.fillRect(0,0,mask.width,mask.height)
    const factor=sw/raster.width
    emit('geometry',{blackMask:mask.toDataURL(),x:left,y:keel-sh,width:sw,height:visibleHeight*factor,
      inside:{x:left+inside.x*factor,y:keel-sh+inside.y*factor,width:inside.width*factor,height:inside.height*factor},viewportWidth:width,viewportHeight:height})
  }
}
onMounted(()=>{ observer=new ResizeObserver(resize); observer.observe(canvas.value!); loadShip(); animation=requestAnimationFrame(tick) })
onUnmounted(()=>{ imageEpoch++; cancelAnimationFrame(animation); observer?.disconnect() })
</script>

<template><canvas ref="canvas" class="replay-voyage" :style="hiddenShip ? { visibility: 'hidden' } : undefined" aria-hidden="true" /></template>
<style scoped>.replay-voyage{position:absolute;inset:0;width:100%;height:100%;pointer-events:none}</style>
