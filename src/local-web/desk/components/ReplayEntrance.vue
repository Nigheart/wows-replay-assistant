<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { strings } from '../strings'
import ReplayVoyage from './ReplayVoyage.vue'
import { arrivalTransform, type ArrivalGeometry } from '../domain/arrivalGeometry'
const props=defineProps<{ready:boolean;shipName?:string;silhouetteSrc?:string;loadedChunks:number;totalChunks:number}>()
const emit=defineEmits<{finished:[];back:[]}>()
const geometry=ref<ArrivalGeometry>()
const leaving=ref(false), progress=ref(0), reduced=ref(false)
const uid=`arrival-${Math.random().toString(36).slice(2)}`
const transform=computed(()=>geometry.value?arrivalTransform(geometry.value,progress.value):'')
const fillOpacity=computed(()=>1-Math.pow(progress.value,1.8))
let frame=0, timer=0, guard=0, started=0, mountedAt=0, finished=false
let media:MediaQueryList|undefined
function finish(){if(finished)return;finished=true;emit('finished')}
function animate(now:number){
  const p=Math.min(1,(now-started)/1350)
  progress.value=p*p*(3-2*p)
  if(p<1)frame=requestAnimationFrame(animate)
  else frame=requestAnimationFrame(finish)
}
function begin(){
  if(!props.ready||!geometry.value||leaving.value||finished)return
  clearTimeout(timer)
  timer=window.setTimeout(()=>{
    leaving.value=true;started=performance.now()
    if(reduced.value){progress.value=1;timer=window.setTimeout(finish,150)}
    else {frame=requestAnimationFrame(animate);guard=window.setTimeout(()=>{progress.value=1;timer=window.setTimeout(finish,80)},2300)}
  },Math.max(0,mountedAt+420-performance.now()))
}
function motion(){reduced.value=media?.matches??false}
watch([()=>props.ready,geometry],begin)
onMounted(()=>{mountedAt=performance.now();media=matchMedia('(prefers-reduced-motion: reduce)');motion();media.addEventListener('change',motion);begin()})
onUnmounted(()=>{finished=true;cancelAnimationFrame(frame);clearTimeout(timer);clearTimeout(guard);media?.removeEventListener('change',motion)})
</script>
<template>
  <Teleport to="body">
    <section class="arrival" :aria-label="strings.arrivalLoading" aria-busy="true">
      <div v-if="!leaving" class="arrival__background" />
      <ReplayVoyage :src="silhouetteSrc" :running="!leaving" :reduced-motion="reduced" :hidden-ship="leaving" @geometry="geometry=$event" />
      <svg v-if="leaving && geometry" class="arrival__transition" :viewBox="`0 0 ${geometry.viewportWidth} ${geometry.viewportHeight}`" preserveAspectRatio="none" aria-hidden="true">
        <defs>
          <mask :id="`${uid}-outside`" maskUnits="userSpaceOnUse" :x="0" :y="0" :width="geometry.viewportWidth" :height="geometry.viewportHeight" style="mask-type:luminance">
            <rect width="100%" height="100%" fill="white" />
            <image :href="geometry.blackMask" :x="geometry.x" :y="geometry.y" :width="geometry.width" :height="geometry.height" :transform="transform" />
          </mask>
          <mask :id="`${uid}-hull`" maskUnits="userSpaceOnUse" :x="0" :y="0" :width="geometry.viewportWidth" :height="geometry.viewportHeight" style="mask-type:alpha">
            <image :href="geometry.blackMask" :x="geometry.x" :y="geometry.y" :width="geometry.width" :height="geometry.height" :transform="transform" />
          </mask>
        </defs>
        <rect width="100%" height="100%" fill="#0b1a22" :mask="`url(#${uid}-outside)`" />
        <rect width="100%" height="100%" fill="#a8beb6" :opacity="fillOpacity" :mask="`url(#${uid}-hull)`" />
      </svg>
      <template v-if="!leaving">
        <header><span>WBR / {{ strings.product }}</span><button class="text-button" @click="emit('back')">{{ strings.goBack }}</button></header>
        <div class="arrival__caption" role="status" aria-live="polite"><p>{{ strings.arrivalKicker }}</p><h1>{{ shipName || strings.arrivalLoading }}</h1><span>{{ ready ? strings.arrivalReady : strings.deskLoading }}</span><small>{{ totalChunks ? `${strings.loadingChunks} ${loadedChunks} / ${totalChunks}` : strings.stageLoadingManifest }}</small></div>
      </template>
    </section>
  </Teleport>
</template>
<style scoped>
.arrival{position:fixed;inset:0;z-index:2000;isolation:isolate;overflow:hidden;color:var(--paper)}.arrival__background{position:absolute;inset:0;background:#0b1a22}.arrival__transition{position:absolute;inset:0;width:100%;height:100%}.arrival header{position:absolute;inset:32px 42px auto;display:flex;justify-content:space-between;align-items:center;font-size:11px;letter-spacing:.1em;color:#a4b9b2}.arrival__caption{position:absolute;top:61%;left:20px;right:20px;text-align:center}.arrival__caption p{font-size:10px;color:#78b4ac;letter-spacing:.12em;margin:0 0 15px}.arrival__caption h1{font-size:30px;font-weight:400;letter-spacing:.1em;margin:0 0 14px}.arrival__caption span{font-size:12px;color:#a4b9b2}.arrival__caption small{display:block;margin-top:20px;font-size:10px;color:#647e7f}
</style>
