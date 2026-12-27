<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useAssetResolver } from '../domain/assets/resolver'
import { SHIP_CLASS_SHAPE, SHIP_CLASS_WAKE, shipClassKey } from '../domain/shipClassShape'
import { presentShipClass } from '../strings'

const props = defineProps<{ shipClass?: string; team: string; selected?: boolean; own?: boolean; sunk?: boolean; direction?: number; detected?: boolean; lastKnown?: boolean }>()
const DETECTION_OUTLINE_COLOR = '#efd58b'
const detectionOutline = computed(() => Boolean(props.detected && !props.lastKnown && !props.sunk))
const outlineColor = computed(() => {
  if (props.sunk) return props.selected ? '#e4dfd2' : '#a7b2ad'
  return detectionOutline.value ? DETECTION_OUTLINE_COLOR : undefined
})

const symbolStyle = computed(() => ({
  transform: [
    props.direction === undefined ? '' : `rotate(${props.direction}deg)`,
    props.own && !props.sunk ? 'scale(1.15)' : '',
    props.selected ? 'scale(1.18)' : '',
  ].filter(Boolean).join(' ') || undefined,
  transformOrigin: '50% 50%',
  // 回放角度离散更新，禁用 CSS 跨 359°/0° 的长路径补间。
  transition: 'none',
  fill: shipTint.value,
  stroke: 'none',
  // D22.M2：失去观测的舰船统一灰化；不透明度由 .map-vessel--last_known 的 .8 承担。
  filter: props.lastKnown ? 'grayscale(1)' : 'none',
}))

const classKey = computed(() => shipClassKey(props.shipClass))
// 形状与 `IconGlyph` 共用 `domain/shipClassShape` 的同一份数据；本组件输出不变。
const classShape = computed(() => SHIP_CLASS_SHAPE[classKey.value])
const label = computed(() => presentShipClass(props.shipClass))
const assets = useAssetResolver()
const officialAsset = computed(() => assets.resolveShipClass(props.shipClass))

const shipTint = computed(() => {
  if (props.sunk) return '#293536'
  if (props.lastKnown && props.team === 'enemy') return props.selected ? '#a2b6b3' : '#819999'
  if (props.own) return '#d2b477'
  if (props.team === 'enemy') return '#c47769'
  if (props.team === 'friendly' || props.own) return '#68aaa0'
  return '#a5b3ad'
})

const rawOfficialSvg = ref<string>()
let fetchGeneration = 0

watch(() => officialAsset.value?.src, async (src) => {
  const generation = ++fetchGeneration
  rawOfficialSvg.value = undefined
  if (!src) return

  try {
    const response = await fetch(src, { credentials: 'same-origin' })
    if (!response.ok || !response.headers.get('content-type')?.toLowerCase().startsWith('image/svg+xml')) return
    const svg = await response.text()
    if (generation === fetchGeneration) rawOfficialSvg.value = svg
  } catch {
    // The current icon remains visible through the explicit self-drawn fallback.
  }
}, { immediate: true })

onBeforeUnmount(() => { fetchGeneration += 1 })

function officialSymbolDataUri(source: string, tint: string, outline: string | undefined): string | undefined {
  if (typeof DOMParser === 'undefined' || typeof XMLSerializer === 'undefined') return undefined
  const parsed = new DOMParser().parseFromString(source, 'image/svg+xml')
  const original = parsed.documentElement
  if (parsed.querySelector('parsererror') || original.localName !== 'svg' || original.namespaceURI !== 'http://www.w3.org/2000/svg') return undefined
  if (original.getAttribute('viewBox') !== '0 0 9 16') return undefined

  const originalChildren = [...original.children]
  if (originalChildren.length === 0 || originalChildren.length > 16 || originalChildren.some((element) => element.localName !== 'path' || element.namespaceURI !== original.namespaceURI)) return undefined

  const output = document.implementation.createDocument('http://www.w3.org/2000/svg', 'svg')
  const svg = output.documentElement
  svg.setAttribute('viewBox', '0 0 24 24')
  svg.setAttribute('width', '24')
  svg.setAttribute('height', '24')
  const group = output.createElementNS(svg.namespaceURI, 'g')
  group.setAttribute('transform', 'translate(12 12) scale(1.35) translate(-4.5 -8)')
  // 原 SVG 白色 path 覆盖大部分船体；黑底露出的窄缝构成舰种分割纹样。
  // 主体白色块染队色，底板染同队深色，保留航母纵分区及战列／巡洋斜纹。
  const divisionTint = `#${[1, 3, 5].map((start) => Math.round(Number.parseInt(tint.slice(start, start + 2), 16) * 0.4).toString(16).padStart(2, '0')).join('')}`

  for (const element of originalChildren) {
    const pathData = element.getAttribute('d')
    if (!pathData || !/^[\sMmLlHhVvCcSsQqTtAaZz0-9.,+\-eE]+$/.test(pathData)) return undefined

    const rawFill = (element.getAttribute('fill') ?? original.getAttribute('fill') ?? 'black').trim().toLowerCase()
    const body = rawFill === '#333333' || rawFill === '#000000' || rawFill === '#000' || rawFill === 'black' || rawFill === 'currentcolor'
    let fill: string
    if (body) {
      fill = divisionTint
    } else if (rawFill === 'white' || rawFill === '#ffffff' || rawFill === '#fff') {
      fill = tint
    } else if (rawFill === 'none') {
      fill = 'none'
    } else {
      return undefined
    }

    const path = output.createElementNS(svg.namespaceURI, 'path')
    path.setAttribute('d', pathData)
    path.setAttribute('fill', fill)
    // 六种官方 SVG 的黑底 path 都是完整船体外形；不对内部舰种分割块描边。
    if (body && outline) {
      path.setAttribute('stroke', outline)
      path.setAttribute('stroke-width', props.sunk ? '0.8' : '0.65')
      path.setAttribute('stroke-linejoin', 'round')
    }
    const fillRule = element.getAttribute('fill-rule')
    if (fillRule === 'evenodd' || fillRule === 'nonzero') path.setAttribute('fill-rule', fillRule)
    group.append(path)
  }

  svg.append(group)
  const serialized = new XMLSerializer().serializeToString(svg)
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(serialized)}`
}

const officialHref = computed(() => rawOfficialSvg.value ? officialSymbolDataUri(rawOfficialSvg.value, shipTint.value, outlineColor.value) : undefined)
</script>

<template>
  <svg class="ship-symbol" :class="[`ship-symbol--${team}`, `ship-symbol--${classKey}`, { 'ship-symbol--selected': selected, 'ship-symbol--own': own, 'ship-symbol--sunk': sunk, 'ship-symbol--last-known': lastKnown }]" :style="symbolStyle" viewBox="0 0 24 24" shape-rendering="geometricPrecision" role="img" :aria-label="label">
    <title>{{ label }}</title>
    <image v-if="officialHref" class="ship-symbol__official" :href="officialHref" x="0" y="0" width="24" height="24" preserveAspectRatio="none" aria-hidden="true" />
    <text v-else x="12" y="16" font-size="10" text-anchor="middle" :fill="shipTint">{{ label.slice(0,1) }}</text>
    <!-- D20.M2：沉船只靠「原舰种形状 + 现有深色 #293536」辨识，不再叠加会遮蔽舰种的横线纹理。 -->
  </svg>
</template>

<style scoped>
/* D22.M1：本文件**不再覆盖 `.ship-symbol` 的 opacity**。
   此前两条 `opacity: 1 !important` 的 specificity（(0,4,0)）高于全局
   `.map-vessel--last_known .ship-symbol { opacity: .8 !important }`（(0,2,0)），
   会把敌舰/选中舰的 last-known 有效不透明度抬到 1；批准口径是「symbol 本身仍 .8」，
   未选与友舰一致、选中沿用全局既有强调（.9）。这里只负责官方内层不再二次叠乘：
   官方 `<image>` 保持 opacity 1 且不自带灰度，灰度只由 `.ship-symbol` 的一层承担。 */
:global(.map-vessel--last_known.map-vessel--enemy) .ship-symbol--last-known .ship-symbol__official { opacity: 1 !important; filter: none !important; }
:global(.map-vessel--sunk) .ship-symbol--sunk { opacity: 1 !important; }
</style>
