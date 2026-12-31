<script setup lang="ts">
import {icon} from './game'
export type Frame={paths:[number,number][][],kills:{point:[number,number],name:string}[]}
defineProps<{frame:Frame,large?:boolean}>()
</script>

<template>
<svg :preserveAspectRatio="large?'xMidYMid meet':'xMidYMid slice'" :viewBox="large?'-30 -30 1040 1040':'0 0 1000 1000'" class="frameOverlay" role="img" aria-label="本舰航迹与击沉敌舰">
  <g v-for="(path,i) in frame.paths" :key="i" fill="none" stroke-linecap="round" stroke-linejoin="round">
    <polyline :points="path.join(' ')" stroke="#03181e" :stroke-width="large?9:16"/>
    <polyline :points="path.join(' ')" stroke="#5ef8da" :stroke-width="large?5:9"/>
    <circle v-if="path.length" :cx="path[path.length-1][0]" :cy="path[path.length-1][1]" :r="large?8:14" fill="#cdfff5" stroke="#0b544f" stroke-width="4"/>
  </g>
  <g v-for="({point:[x,y],name},i) in frame.kills" :key="'kill'+i" :transform="'translate('+x+','+y+')'">
    <title>{{name}}</title>
    <g :transform="large?'scale(1)':'scale(1.65)'">
      <circle r="23" fill="#952e29" stroke="#ffaf89" stroke-width="3"/>
      <image :href="icon('icon_stat_frag')" x="-18" y="-18" width="36" height="36"/>
    </g>
    <text v-if="large" :x="x>650?-33:33" :text-anchor="x>650?'end':'start'" y="8" fill="#ffd4bf" font-size="25" font-weight="bold" stroke="#081a22" stroke-width="6" paint-order="stroke">{{name}}</text>
  </g>
</svg>
</template>
