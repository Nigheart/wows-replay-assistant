<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { strings } from '../strings'
import { GENERIC_HULL_PATH, GENERIC_HULL_VIEWBOX } from '../domain/shipSilhouette'

/**
 * 本舰舰影血量计（D20.O1；D22.O2／O3 收敛为单套读数）。
 *
 * 收起态与展开态复用**同一套**舰影与水平 HP 填色：官方舰影资源可用时用其栅格遮罩，
 * 否则沿用 D19 既有自绘剪影路径；不新画舰影。展开态只保留精确数值，
 * **不再渲染舰影下方独立的普通 HP 条**（D22.O3），收起态以 compact（高度 40px、
 * 宽度自适应）呈现同一读数；两处共用同一份读数，不新增读数方式。
 *
 * 缺失耐久比例时不画任何暗示 0% 的实心填充，改走既有未知纹理并给出可读文案。
 */
const props = withDefaults(defineProps<{
  hp?: number
  maxHp?: number
  hpPercent?: number
  label: string
  silhouetteSrc?: string
  compact?: boolean
  title?: string
}>(), { compact: false })

const emit = defineEmits<{ loaded: []; failed: [] }>()

const silhouetteLoaded = ref(false)
watch(() => props.silhouetteSrc, () => { silhouetteLoaded.value = false }, { immediate: true })

const maskImage = computed(() => props.silhouetteSrc ? `url("${props.silhouetteSrc}")` : undefined)
const hpClip = computed(() => props.hpPercent === undefined ? 'inset(0)' : `inset(0 ${100 - props.hpPercent}% 0 0)`)

// 同一页面存在收起／展开两个实例，clipPath 与 pattern 的 id 必须互不相同。
let instanceSeed = 0
const uid = `own-hull-gauge-${++instanceSeed}-${Math.random().toString(36).slice(2, 7)}`
const clipId = `own-review-hull-clip-${uid}`
const unknownPatternId = `own-review-hp-unknown-${uid}`
const fillGradientId = `own-review-hp-fill-${uid}`
const hullPath = GENERIC_HULL_PATH

function numberText(value: number | undefined): string {
  return value === undefined ? strings.missingMeasurement : new Intl.NumberFormat('zh-CN', { maximumFractionDigits: 0 }).format(value)
}

const readingText = computed(() => `${numberText(props.hp)} / ${numberText(props.maxHp)} ${strings.hp}`)
const ariaText = computed(() => `${props.label} · ${readingText.value}`)

/**
 * D25.1：compact 读数列的稳定预算。
 *
 * 同舰视口内 HP 数字位数变化只改变填色，不改变舰影框：读数列按「本场上限的最宽格式」
 * 与「未知读数」两者较宽者预留（CJK 记 2 个字符宽），真实读数不超过该预算。
 */
const readingBudgetText = computed(() => {
  const unit = (text: string): number => [...text].reduce((sum, char) => sum + (/[\u2e80-\u9fff\uff00-\uffef]/.test(char) ? 2 : 1), 0)
  const maximum = numberText(props.maxHp)
  const known = `${maximum} / ${maximum} ${strings.hp}`
  const unknown = `${strings.missingMeasurement} / ${strings.missingMeasurement} ${strings.hp}`
  return unit(known) >= unit(unknown) ? known : unknown
})

function onLoaded(): void {
  silhouetteLoaded.value = true
  emit('loaded')
}

function onFailed(): void {
  silhouetteLoaded.value = false
  emit('failed')
}
</script>

<template>
  <section
    class="own-review__hull"
    :class="{ 'own-hull-gauge--compact': compact }"
    :aria-label="label"
  >
    <img v-if="silhouetteSrc" class="own-review__hull-preload" :src="silhouetteSrc" alt="" aria-hidden="true" @load="onLoaded" @error="onFailed" />
    <div
      v-if="silhouetteLoaded && silhouetteSrc"
      class="own-review__hull-raster"
      role="img"
      :aria-label="ariaText"
      :title="title"
      :style="{ '--own-hull-mask-image': maskImage }"
    >
      <div class="own-review__hull-raster-layer own-review__hull-raster-layer--base"></div>
      <div class="own-review__hull-raster-clip" :style="{ clipPath: hpClip }">
        <div class="own-review__hull-raster-layer" :class="hpPercent === undefined ? 'own-review__hull-raster-layer--unknown' : 'own-review__hull-raster-layer--hp'" />
      </div>
    </div>


    <template v-if="compact">
      <!-- D25.1：读数列宽度由不可见的预算尺决定，数字位数变化不再挤压舰影。 -->
      <span class="own-hull-gauge__compact-slot">
        <strong class="own-hull-gauge__compact-reading">{{ readingText }}</strong>
        <span class="own-hull-gauge__compact-ruler" aria-hidden="true">{{ readingBudgetText }}</span>
      </span>
    </template>
    <template v-else>
      <small>{{ label }}</small>
      <!-- D22.O3：只保留精确数值，不再有舰影下方的独立普通 HP 条。 -->
      <div class="own-review__hp-reading own-review__hp-reading--value">
        <strong>{{ readingText }}</strong>
      </div>
    </template>
  </section>
</template>
