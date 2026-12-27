<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { assetLabel, type IconKind } from '../domain/localAssets'
import { useAssetResolver } from '../domain/assets/resolver'
import { cachedImageProbe, startImageProbe, type ImageProbeHandle } from '../domain/iconAssetProbe'
import { SHIP_CLASS_SHAPE, shipClassKey } from '../domain/shipClassShape'

const props = withDefaults(defineProps<{
  kind: IconKind
  name?: string
  assetKey?: string
  label?: string
  size?: number | string
  /** D22.F2：长条勋带需要非方形尺寸，分别覆盖宽度与高度。 */
  width?: number | string
  height?: number | string
  tint?: string
  /** D20.M3：图标来源；`vector` 强制走自绘回落，不再请求官方资源。 */
  source?: 'official' | 'vector'
}>(), { size: 28 })

const assets = useAssetResolver()
const ribbonSubasset = '::subribbon'
const ribbonNormalAsset = '::ribbon'
const isSubribbon = computed(() => props.kind === 'ribbon' && props.assetKey?.endsWith(ribbonSubasset) === true)
const isNormalRibbon = computed(() => props.kind === 'ribbon' && props.assetKey?.endsWith(ribbonNormalAsset) === true)
const name = computed(() => {
  const raw = props.assetKey || props.name
  if (raw?.endsWith(ribbonSubasset)) return raw.slice(0, -ribbonSubasset.length)
  if (raw?.endsWith(ribbonNormalAsset)) return raw.slice(0, -ribbonNormalAsset.length)
  return raw
})
const ribbonChoice = computed(() => isSubribbon.value ? true : isNormalRibbon.value ? false : undefined)
// D20.M3：来源为 vector 时不做官方解析，直接使用既有自绘／字符回落。
const asset = computed(() => props.source === 'vector' ? undefined : assets.resolve(props.kind, name.value, { subribbon: ribbonChoice.value }))
const visibleSrc = ref('')
watch(asset, (value) => { visibleSrc.value = value?.src ?? '' }, { immediate: true })

const accessibleLabel = computed(() => props.label || asset.value?.label || assetLabel(props.kind, name.value, ribbonChoice.value))
const iconWidth = computed(() => {
  const value = props.width ?? props.size
  return typeof value === 'number' ? `${value}px` : value
})
const iconHeight = computed(() => {
  const value = props.height ?? props.size
  return typeof value === 'number' ? `${value}px` : value
})
const style = computed(() => ({ width: iconWidth.value, height: iconHeight.value, color: props.tint }))
/**
 * 非 `class` 类图标的字符回落。
 *
 * `class` 不再有字符回落：缺官方图标时按舰种绘制既有 24×24 形状（未知用既有菱形），
 * 避免全部舰种退化为同一个文字。
 */
const fallback = computed(() => {
  switch (props.kind) {
    case 'kill': return '×'
    case 'consumable': return '◇'
    case 'ribbon': return '勋'
    case 'achievement': return '★'
    case 'silhouette': return '?'
    case 'map': return '⌖'
    default: return ''
  }
})
const maskStyle = computed(() => ({
  ...style.value,
  maskImage: `url("${visibleSrc.value}")`,
  WebkitMaskImage: `url("${visibleSrc.value}")`,
}))
/** 舰种形状：与 `ShipSymbol` 共用同一份形状数据；未知舰种用既有菱形。 */
const classShape = computed(() => SHIP_CLASS_SHAPE[shipClassKey(name.value)])

/**
 * mask 可用性探测：CSS mask 的资源 404 不会触发任何事件，必须先用图片加载事件确认。
 * 探测期间与不可用时都显示自绘形状，避免空白；迟到结果用 generation 丢弃。
 */
const maskReady = ref(false)
let probeGeneration = 0
let probeHandle: ImageProbeHandle | undefined

function stopClassProbe(): void {
  probeGeneration += 1
  probeHandle?.cancel()
  probeHandle = undefined
}

/**
 * D26 TP10.6：上报舰种图标的实际读取结果。
 *
 * 只有导入包（private）上下文提供汇总；官方与本地上下文没有该句柄，行为不变。
 */
function reportClassProbe(result: 'ok' | 'fail'): void {
  if (result === 'ok') assets.privateAssets?.markAttempted('classIcon')
  else assets.privateAssets?.markFailed('classIcon')
}

function syncClassProbe(): void {
  stopClassProbe()
  maskReady.value = false
  const src = visibleSrc.value
  if (props.kind !== 'class' || props.source === 'vector' || !src) return
  const generation = probeGeneration
  const cached = cachedImageProbe(src)
  if (cached) {
    maskReady.value = cached === 'ok'
    reportClassProbe(cached)
    return
  }
  probeHandle = startImageProbe(src, (result) => {
    if (generation !== probeGeneration) return
    maskReady.value = result === 'ok'
    reportClassProbe(result)
    probeHandle = undefined
  })
}

watch([visibleSrc, () => props.kind, () => props.source], syncClassProbe, { immediate: true })
onBeforeUnmount(stopClassProbe)
</script>

<template>
  <span class="icon-glyph" :style="style" role="img" :aria-label="accessibleLabel" :title="accessibleLabel">
    <template v-if="kind === 'class'">
      <span v-if="maskReady" class="icon-glyph__mask" :style="maskStyle" aria-hidden="true" />

    </template>
    <img v-else-if="visibleSrc" :src="visibleSrc" :alt="accessibleLabel" @error="visibleSrc = ''">

  </span>
</template>

<style scoped>
.icon-glyph {
  display: inline-grid;
  flex: 0 0 auto;
  place-items: center;
  overflow: hidden;
  color: #a9bac0;
  vertical-align: middle;
}

.icon-glyph img {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: contain;
}

.icon-glyph__mask {
  display: block;
  background: currentColor;
  mask-repeat: no-repeat;
  mask-position: center;
  mask-size: contain;
  -webkit-mask-repeat: no-repeat;
  -webkit-mask-position: center;
  -webkit-mask-size: contain;
}

/* 缺官方舰种图标时的自绘形状（与 ShipSymbol 同一份 24×24 路径）。 */
.icon-glyph__shape {
  display: block;
  width: 100%;
  height: 100%;
}

.icon-glyph__fallback {
  font-size: .75em;
  font-weight: 750;
  text-align: center;
  line-height: 1;
  opacity: .86;
}
</style>
