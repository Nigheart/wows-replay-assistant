<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useAssetResolver } from '../domain/assets/resolver'
import { cachedImageProbe, startImageProbe, type ImageProbeHandle } from '../domain/iconAssetProbe'
import { strings } from '../strings'

/**
 * 持续伤害状态图标（D35）。
 *
 * 本舰复盘、状态历史图例与状态带左端共用同一个组件：
 * - 复用既有资源解析器读取官方起火／进水 PNG（`kill` 类 FIRE／FLOODING），
 *   按播放台实例的 official／private／local 资源上下文解析，不新增业务请求边界；
 * - 官方 PNG 是白色／单色位图，`<img>` 无法用 color 着色，因此以透明轮廓作遮罩
 *   统一着色：起火红、进水蓝，形状仍可辨；
 * - 遮罩资源加载失败时回退同一套自绘起火／进水形状（不空白、不谎称官方图）；
 * - 不改变 `IconGlyph` 的全局 kill／ribbon／consumable 行为，也不改变火灾／进水判定、
 *   次数或时间区间。
 */
const props = withDefaults(defineProps<{
  kind: 'fire' | 'flood'
  /** 图标边长（像素或 CSS 长度）；默认与状态历史图例一致。 */
  size?: number | string
  /** 无障碍名称；缺省按起火／进水给中文名。 */
  label?: string
}>(), { size: 14 })

/** 起火红／进水蓝：本舰复盘与状态历史统一使用这一组颜色。 */
const FIRE_COLOR = '#d1765e'
const FLOOD_COLOR = '#68a3c9'

const assets = useAssetResolver()
const iconName = computed(() => props.kind === 'fire' ? 'FIRE' : 'FLOODING')
const asset = computed(() => assets.resolve('kill', iconName.value))
const src = computed(() => asset.value?.src ?? '')
const color = computed(() => props.kind === 'fire' ? FIRE_COLOR : FLOOD_COLOR)
const accessibleLabel = computed(() => props.label ?? asset.value?.label ?? (props.kind === 'fire' ? strings.burningFire : strings.burningFlood))
const boxStyle = computed(() => {
  const size = typeof props.size === 'number' ? `${props.size}px` : props.size
  return { width: size, height: size }
})

/**
 * CSS mask 的资源 404 不触发任何事件，必须先用图片加载事件探测；探测期间与不可用时
 * 都显示自绘形状，迟到结果用 generation 丢弃（与 IconGlyph 的 mask 探测同一策略）。
 */
const maskReady = ref(false)
let generation = 0
let probe: ImageProbeHandle | undefined

function stopProbe(): void {
  generation += 1
  probe?.cancel()
  probe = undefined
}

function syncProbe(): void {
  stopProbe()
  maskReady.value = false
  const current = src.value
  if (!current) return
  const result = cachedImageProbe(current)
  if (result) {
    maskReady.value = result === 'ok'
    return
  }
  const currentGeneration = generation
  probe = startImageProbe(current, (outcome) => {
    if (currentGeneration !== generation) return
    maskReady.value = outcome === 'ok'
    probe = undefined
  })
}

watch(src, syncProbe, { immediate: true })
onBeforeUnmount(stopProbe)

/** 自绘回退形状：与既有本舰复盘火焰／水滴同一路径，只在实际缺资源时出现。 */
const FIRE_PATH = 'M13.2 1.5c.8 4.1-2.5 5.2-1.6 8.2.4 1.3 1.4 1.8 2.4 1.6 1.8-.4 2.1-2.8 1.4-4.5 3.2 2.2 5.1 5 5.1 8.2a8.5 8.5 0 0 1-17 0c0-3.2 1.8-6.1 5.4-8.9-.3 3.1.1 4.1 1.1 4.2 1.5.1 1-2.1 1.2-3.4.3-1.8 1.2-3.7 2-5.4Z'
const FLOOD_PATH = 'M12 1.8C9 6.2 4.7 10.5 4.7 15a7.3 7.3 0 0 0 14.6 0c0-4.5-4.3-8.8-7.3-13.2Zm0 18.2a5 5 0 0 1-5-5c0-2.2 1.8-4.9 5-9.4 3.2 4.5 5 7.2 5 9.4a5 5 0 0 1-5 5Z'
</script>

<template>
  <span class="status-state-icon" :style="boxStyle" role="img" :aria-label="accessibleLabel" :title="accessibleLabel">
    <span
      v-if="maskReady"
      class="status-state-icon__mask"
      :style="{ maskImage: `url('${src}')`, WebkitMaskImage: `url('${src}')`, backgroundColor: color }"
      aria-hidden="true"
    />

  </span>
</template>

<style scoped>
.status-state-icon {
  display: inline-grid;
  flex: 0 0 auto;
  place-items: center;
  overflow: hidden;
  vertical-align: middle;
}

.status-state-icon__mask {
  display: block;
  width: 100%;
  height: 100%;
  mask-repeat: no-repeat;
  mask-position: center;
  mask-size: contain;
  -webkit-mask-repeat: no-repeat;
  -webkit-mask-position: center;
  -webkit-mask-size: contain;
}

.status-state-icon__shape {
  display: block;
  width: 100%;
  height: 100%;
}
</style>
