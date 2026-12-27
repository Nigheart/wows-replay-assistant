<script setup lang="ts">
import {tier,flag,typeIcon,classes} from './game'
defineProps<{ship:any}>()
</script>
<template><span class="identity" :title="ship?.name">
<img v-if="ship?.nation" :src="flag(ship)" class="flag" alt="">
<img v-if="ship?.kind" :src="typeIcon(ship)" :title="classes[ship.kind]" alt="">
<span class="tier">{{tier(ship?.tier)}}</span><span>{{ship?.name||'未知舰船'}}</span></span></template>
<style scoped>
.identity{display:inline-flex;align-items:center;gap:5px;font-weight:550;white-space:nowrap;max-width:215px}
.identity img{width:18px;height:14px;object-fit:contain}.identity .flag{width:25px;height:18px}.tier{width:21px;text-align:center;color:#aec6d3}.identity span:last-child{overflow:hidden;text-overflow:ellipsis}
@media(max-width:1400px){.identity{max-width:192px;gap:3px}}
</style>
