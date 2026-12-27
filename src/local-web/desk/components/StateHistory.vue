<script setup lang="ts">
import { replaySpeedKnots } from '../domain/deskPresentation'
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import type { ConsumableActivation, ReplayDataset, ValueSample } from '../domain/types'
import { formatReplayTime } from '../domain/history'
import { buildBurningIntervals, type BurningInterval } from '../domain/burningIntervals'
import { assetLabel } from '../domain/localAssets'
import { consumableIconColor } from '../domain/mapPresentation'
import { strings } from '../strings'
import IconGlyph from './IconGlyph.vue'
import StatusStateIcon from './StatusStateIcon.vue'

/**
 * 本舰状态历史（D20.S1／S2；D22.S1／S2／S3；D23.S1／S3／S4；D25.4）。
 *
 * HP／已知上限／航速保留为主图；实际出现的消耗品种类与起火／进水数量区间作为低透明细通道
 * 叠加在主图底部。无消耗品种类时不占行。起火／进水只按样本有效窗绘制，不跨观测缺口，也不把
 * 缺少 `validUntilSeconds` 的末样本延展至整局。D22.S2 去掉孤立的「时间（分：秒）」轴标题，
 * 实际刻度仍由图表下方时间轴承担，纵轴单位与内容标识保留。
 *
 * D25.4：每种消耗品与起火／进水的图例改用既有官方图标＋中文名称；主图每条状态带左端
 * （图外留白区）放同一图标并与其垂直中心对齐。为保证图标不重叠，只最小增大带间距，
 * 仍叠加在主图上，不恢复独立甘特；状态区间语义、未知与末样本处理不变。
 */
const props = defineProps<{ dataset: ReplayDataset; currentTime: number }>()
const emit = defineEmits<{ seek: [seconds: number] }>()

const SVG_WIDTH = 720
const PLOT_LEFT = 84
const PLOT_RIGHT = 636
const PLOT_TOP = 30
const PLOT_BOTTOM = 180
const SVG_HEIGHT = PLOT_BOTTOM + 12
const CONSUMABLE_BAND_HEIGHT = 4
const STATUS_BAND_HEIGHT = 12
const LEGEND_ICON_SIZE = 14
/** 图标右缘距绘图区左缘的单位数：留在图外留白区并避开纵轴刻度。 */
const BAND_ICON_RIGHT = PLOT_LEFT - 18
const CHART_WIDTH = PLOT_RIGHT - PLOT_LEFT

/**
 * D25.4：状态带图标尺寸与带间距按图表容器实际宽度换算。
 *
 * 图标是固定像素、带间距按 viewBox 等比缩放，两者比例必须由容器宽度统一：
 * 优先 16px 且相邻图标至少 2px 间隙；容器变窄时先缩图标到 9px，再增大带间距，
 * 保证任何视口下图标都不重叠。仍叠加在主图上，不恢复独立甘特。
 */
const surface = ref<HTMLElement | null>(null)
const surfaceWidth = ref(SVG_WIDTH)
let surfaceObserver: ResizeObserver | undefined

onMounted(() => {
  const node = surface.value
  if (!node) return
  surfaceWidth.value = node.clientWidth || SVG_WIDTH
  if ('ResizeObserver' in window) {
    surfaceObserver = new ResizeObserver((entries) => {
      const entry = entries[0]
      if (entry) surfaceWidth.value = entry.contentRect.width || SVG_WIDTH
    })
    surfaceObserver.observe(node)
  }
})
onBeforeUnmount(() => surfaceObserver?.disconnect())

const BASE_BAND_GAP = 7
const BAND_ICON_MIN = 9
const BAND_ICON_MAX = 16
const BAND_ICON_GAP_MIN = 2

const bandMetrics = computed(() => {
  const scale = Math.max(surfaceWidth.value, 240) / SVG_WIDTH
  let iconSize = Math.min(BAND_ICON_MAX, Math.floor((CONSUMABLE_BAND_HEIGHT + BASE_BAND_GAP) * scale) - BAND_ICON_GAP_MIN)
  let gap = BASE_BAND_GAP
  if (iconSize < BAND_ICON_MIN) {
    iconSize = BAND_ICON_MIN
    gap = Math.ceil((iconSize + BAND_ICON_GAP_MIN) / scale) - CONSUMABLE_BAND_HEIGHT
  }
  return { iconSize, gap }
})

const unavailable = strings.missingMeasurement
const ownShip = computed(() => props.dataset.roster.find((entry) => entry.isOwnShip))
const ownHistory = computed(() => props.dataset.ships.find((ship) => ship.roster.objectId === ownShip.value?.objectId))
const timeStart = computed(() => props.dataset.timing.startSeconds)
const timeEnd = computed(() => Math.max(props.dataset.timing.recordedEndSeconds, timeStart.value + 1))
const sharedCursorX = computed(() => `${(chartX(props.currentTime) / SVG_WIDTH) * 100}%`)

function availableSamples(samples: ValueSample[], availability: string): ValueSample[] {
  if (!['available', 'partial'].includes(availability)) return []
  return samples
    .filter((sample) => Number.isFinite(sample.value) && Number.isFinite(sample.tSeconds))
    .slice()
    .sort((left, right) => left.tSeconds - right.tSeconds)
}

// This stays independent of playback time. Rebuilding series geometry only
// happens when a replay dataset changes, not on every animation frame.
const hpSamples = computed(() => availableSamples(ownHistory.value?.hpSamples ?? [], ownHistory.value?.healthAvailability ?? 'unavailable'))
const maxHpSamples = computed(() => availableSamples(ownHistory.value?.maxHpSamples ?? [], ownHistory.value?.healthAvailability ?? 'unavailable'))
const speedSamples = computed(() => availableSamples(ownHistory.value?.speedRawSamples ?? [], ownHistory.value?.speedAvailability ?? 'unavailable')
  .flatMap((sample) => {
    const value = replaySpeedKnots(sample.value)
    return value === undefined ? [] : [{ ...sample, value }]
  }))
const observedSpeedPeak = computed(() => {
  let maximum = 0
  for (const sample of speedSamples.value) maximum = Math.max(maximum, sample.value)
  return Math.max(10, Math.ceil(maximum / 10) * 10)
})
const hpScaleMaximum = computed(() => {
  let maximum = 0
  for (const sample of maxHpSamples.value) maximum = Math.max(maximum, sample.value)
  for (const sample of hpSamples.value) maximum = Math.max(maximum, sample.value)
  return maximum
})
const hasHpSamples = computed(() => hpSamples.value.length > 0 || maxHpSamples.value.length > 0)

function chartX(seconds: number): number {
  const ratio = (seconds - timeStart.value) / (timeEnd.value - timeStart.value)
  return PLOT_LEFT + Math.max(0, Math.min(1, ratio)) * CHART_WIDTH
}

function hpY(value: number): number {
  const maximum = hpScaleMaximum.value
  const ratio = maximum > 0 ? Math.max(0, Math.min(1, value / maximum)) : 0
  return PLOT_BOTTOM - ratio * (PLOT_BOTTOM - PLOT_TOP)
}

function speedY(value: number): number {
  const ratio = value / observedSpeedPeak.value
  return PLOT_BOTTOM - Math.max(0, Math.min(1, ratio)) * (PLOT_BOTTOM - PLOT_TOP)
}

interface ChartSegment {
  id: string
  line: string
  area?: string
}

function seriesSegments(samples: ValueSample[], yFor: (value: number) => number, fillToBaseline = false, stepAfter = false, requireValidityWindow = false): ChartSegment[] {
  const result: ChartSegment[] = []
  let current: ValueSample[] = []

  const flush = () => {
    if (!current.length) return
    const first = current[0]
    const last = current[current.length - 1]
    const commands = [`M${chartX(first.tSeconds).toFixed(2)},${yFor(first.value).toFixed(2)}`]
    for (let index = 1; index < current.length; index += 1) {
      const previous = current[index - 1]
      const sample = current[index]
      const x = chartX(sample.tSeconds).toFixed(2)
      if (stepAfter) commands.push(`L${x},${yFor(previous.value).toFixed(2)}`)
      commands.push(`L${x},${yFor(sample.value).toFixed(2)}`)
    }
    const line = commands.join(' ')
    const validEnd = last.validUntilSeconds === undefined
      ? last.tSeconds
      : Math.max(last.tSeconds, Math.min(timeEnd.value, last.validUntilSeconds))
    const extendedLine = validEnd > last.tSeconds
      ? `${line} L${chartX(validEnd).toFixed(2)},${yFor(last.value).toFixed(2)}`
      : line
    const area = fillToBaseline
      ? `${extendedLine} L${chartX(validEnd).toFixed(2)},${PLOT_BOTTOM} L${chartX(first.tSeconds).toFixed(2)},${PLOT_BOTTOM} Z`
      : undefined
    result.push({ id: `${first.tSeconds}-${last.tSeconds}`, line: extendedLine, area })
    current = []
  }

  for (const sample of samples) {
    const previous = current[current.length - 1]
    if (previous && (
      (previous.validUntilSeconds !== undefined && sample.tSeconds > previous.validUntilSeconds)
      || (requireValidityWindow && previous.validUntilSeconds === undefined)
    )) flush()
    current.push(sample)
  }
  flush()
  return result
}

const hpSegments = computed(() => seriesSegments(hpSamples.value, hpY, true, true, true))
const maxHpSegments = computed(() => seriesSegments(maxHpSamples.value, hpY, false, true))
const speedSegments = computed(() => seriesSegments(speedSamples.value, speedY, false, false, true))
const consumablesAvailable = computed(() => ['available', 'partial'].includes(props.dataset.consumablesCapability.availability))
const burningAvailable = computed(() => ['available', 'partial'].includes(props.dataset.burningFlagsCapability?.availability ?? 'unknown'))

const ownConsumables = computed(() => {
  const id = ownShip.value?.objectId
  if (!id || !consumablesAvailable.value) return []
  return props.dataset.consumables
    .filter((item) => item.objectId === id && Number.isFinite(item.startSeconds) && Number.isFinite(item.nominalEndSeconds))
    .filter((item) => (item.effectiveEndSeconds ?? item.nominalEndSeconds) > item.startSeconds)
    .filter((item) => item.startSeconds < timeEnd.value && (item.effectiveEndSeconds ?? item.nominalEndSeconds) > timeStart.value)
    .slice()
    .sort((left, right) => left.startSeconds - right.startSeconds)
})

function intervalEnd(item: ConsumableActivation): number {
  return item.effectiveEndSeconds ?? item.nominalEndSeconds
}

function intervalDescription(item: ConsumableActivation): string {
  const endLabel = item.effectiveEndSeconds === undefined ? strings.historyNominalEnd : strings.historyRecordedEnd
  return `${consumableName(item.kind)}：${formatReplayTime(item.startSeconds)} 至 ${formatReplayTime(intervalEnd(item))}（${endLabel}）`
}

function consumableName(kind: string): string {
  return assetLabel('consumable', kind) || strings.historyLaneUnknownKind
}

interface StateBandInterval {
  key: string
  start: number
  end: number
  color: string
  title: string
  count?: number
}

interface StateBand {
  key: string
  label: string
  unknown: boolean
  color: string
  height: number
  intervals: StateBandInterval[]
  /** D25.4：状态带对应图标（复用既有 localAssets 映射，不新增资源）。 */
  iconKind: 'consumable' | 'kill'
  iconName: string
  y: number
}

/** 消耗品类型只按真实出现种类排列；不存在空的预留通道。 */
const consumableLaneKinds = computed(() => {
  const groups = new Map<string, ConsumableActivation[]>()
  for (const item of ownConsumables.value) {
    const group = groups.get(item.kind) ?? []
    group.push(item)
    groups.set(item.kind, group)
  }
  return [...groups.entries()]
    .map(([kind, items]) => ({ kind, items, firstStart: items[0]?.startSeconds ?? 0 }))
    .sort((left, right) => left.firstStart - right.firstStart || left.kind.localeCompare(right.kind))
})

const fireSamples = computed(() => ownHistory.value?.burningFlagsSamples ?? [])
const fireIntervals = computed(() => buildBurningIntervals('fire', burningAvailable.value ? fireSamples.value : [], timeEnd.value))
const floodIntervals = computed(() => buildBurningIntervals('flood', burningAvailable.value ? fireSamples.value : [], timeEnd.value))

const statusBands = computed<StateBand[]>(() => {
  const definitions: Omit<StateBand, 'y'>[] = consumableLaneKinds.value.map((group) => ({
    key: `consumable-${group.kind}`,
    label: consumableName(group.kind),
    unknown: false,
    color: consumableIconColor(group.kind),
    height: CONSUMABLE_BAND_HEIGHT,
    iconKind: 'consumable',
    iconName: group.kind,
    intervals: group.items.flatMap((item, index) => {
      const end = Math.min(intervalEnd(item), timeEnd.value)
      if (!(end > item.startSeconds)) return []
      return [{
        key: `${group.kind}-${item.startSeconds}-${index}`,
        start: item.startSeconds,
        end,
        color: consumableIconColor(group.kind),
        title: intervalDescription(item),
      }]
    }),
  }))

  definitions.push({
    key: 'state-fire',
    label: strings.historyLaneFire,
    unknown: !burningAvailable.value || fireSamples.value.length === 0,
    color: '#d1765e',
    height: STATUS_BAND_HEIGHT,
    iconKind: 'kill',
    iconName: 'FIRE',
    intervals: fireIntervals.value,
  })
  definitions.push({
    key: 'state-flood',
    label: strings.historyLaneFlood,
    unknown: !burningAvailable.value || fireSamples.value.length === 0,
    color: '#68a3c9',
    height: STATUS_BAND_HEIGHT,
    iconKind: 'kill',
    iconName: 'FLOODING',
    intervals: floodIntervals.value,
  })

  const gap = bandMetrics.value.gap
  const totalHeight = definitions.reduce((height, band) => height + band.height, 0)
    + Math.max(0, definitions.length - 1) * gap
  let nextY = PLOT_BOTTOM - totalHeight
  return definitions.map((band) => {
    const result = { ...band, y: nextY }
    nextY += band.height + gap
    return result
  })
})

const consumableLegend = computed(() => consumableLaneKinds.value.map((group) => ({
  kind: group.kind,
  color: consumableIconColor(group.kind),
  count: group.items.length,
  label: consumableName(group.kind),
})))

/**
 * D25.4：状态带左端图标的定位。
 *
 * 叠加层与 SVG 同尺寸等比缩放，因此用 viewBox 百分比定位即可与带垂直中心对齐；
 * 图标右缘固定在绘图区左侧留白内，任一视口都不会压到折线区。
 */
function bandMarkStyle(band: StateBand): Record<string, string> {
  return {
    top: `${((band.y + band.height / 2) / SVG_HEIGHT) * 100}%`,
    right: `${((SVG_WIDTH - BAND_ICON_RIGHT) / SVG_WIDTH) * 100}%`,
  }
}

const chartTimes = computed(() => [timeStart.value, timeStart.value + (timeEnd.value - timeStart.value) / 2, timeEnd.value])
const speedMinimumLabel = computed(() => speedSamples.value.length ? '0' : '')
const speedMaximumLabel = computed(() => speedSamples.value.length ? String(observedSpeedPeak.value) : '')
const plotCentreY = (PLOT_TOP + PLOT_BOTTOM) / 2

function laneIntervalX(interval: StateBandInterval | BurningInterval): { x: number; width: number } {
  const left = chartX(interval.start)
  const right = chartX(interval.end)
  return { x: left, width: Math.max(1.5, right - left) }
}

function timeFromPointer(event: PointerEvent): number {
  const element = event.currentTarget
  if (!(element instanceof Element)) return props.currentTime
  const bounds = element.getBoundingClientRect()
  if (!bounds.width) return props.currentTime
  const rawRatio = element instanceof SVGSVGElement
    ? ((event.clientX - bounds.left) / bounds.width * SVG_WIDTH - PLOT_LEFT) / CHART_WIDTH
    : (event.clientX - bounds.left) / bounds.width
  const ratio = Math.max(0, Math.min(1, rawRatio))
  return timeStart.value + ratio * (timeEnd.value - timeStart.value)
}

function startScrub(event: PointerEvent) {
  const element = event.currentTarget
  if (element instanceof HTMLElement || element instanceof SVGElement) element.setPointerCapture(event.pointerId)
  emit('seek', timeFromPointer(event))
}

function continueScrub(event: PointerEvent) {
  const element = event.currentTarget
  if (!(element instanceof Element) || !element.hasPointerCapture(event.pointerId)) return
  emit('seek', timeFromPointer(event))
}

function endScrub(event: PointerEvent) {
  const element = event.currentTarget
  if (element instanceof Element && element.hasPointerCapture(event.pointerId)) element.releasePointerCapture(event.pointerId)
}

function seekByKeyboard(event: KeyboardEvent) {
  const step = event.shiftKey ? 30 : 5
  let seconds: number | undefined
  if (event.key === 'ArrowLeft' || event.key === 'ArrowDown') seconds = props.currentTime - step
  if (event.key === 'ArrowRight' || event.key === 'ArrowUp') seconds = props.currentTime + step
  if (event.key === 'Home') seconds = timeStart.value
  if (event.key === 'End') seconds = timeEnd.value
  if (seconds === undefined) return
  event.preventDefault()
  emit('seek', Math.max(timeStart.value, Math.min(timeEnd.value, seconds)))
}

const currentTimeText = computed(() => `${formatReplayTime(props.currentTime)} / ${formatReplayTime(timeEnd.value)}`)
</script>

<template>
  <section class="state-history" aria-labelledby="state-history-title">
    <header class="state-history__head">
      <div>
        <p class="state-history__eyebrow">{{ strings.stateHistoryEyebrow }}</p>
        <h2 id="state-history-title">{{ strings.stateHistoryTitle }}</h2>
      </div>
      <div class="state-history__head-meta">
        <span class="state-history__ship">{{ ownShip?.shipName || strings.shipNameUnknown }}</span>
        <span class="state-history__time">{{ currentTimeText }}</span>
      </div>
    </header>

    <div class="history-timeline">
      <div class="history-chart__title">
        <div class="history-chart__heading">
          <b>{{ strings.stateHistoryTrendTitle }}</b>
          <div class="history-chart__legend">
            <span><i class="chart-key chart-key--hp" />{{ strings.currentHp }} · HP</span>
            <span v-if="maxHpSamples.length"><i class="chart-key chart-key--max-hp" />{{ strings.stateHistoryMaxHp }}</span>
            <span><i class="chart-key chart-key--speed" />{{ strings.stateHistorySpeed }}</span>
            <!-- D25.4／D35：起火／进水图例改用官方图标＋统一红／蓝着色与中文名称。 -->
            <span><StatusStateIcon kind="fire" :label="strings.historyLaneFire" :size="LEGEND_ICON_SIZE" />{{ strings.historyLaneFire }}</span>
            <span><StatusStateIcon kind="flood" :label="strings.historyLaneFlood" :size="LEGEND_ICON_SIZE" />{{ strings.historyLaneFlood }}</span>
          </div>
          <!-- D23.S1：图例解释主图背景内的消耗品细通道。 -->
          <div v-if="consumablesAvailable" class="history-chart__legend history-chart__legend--consumables">
            <span class="history-chart__legend-title">{{ strings.historyConsumableOverlay }}</span>
            <span v-for="item in consumableLegend" :key="item.kind">
              <IconGlyph class="history-legend-icon" kind="consumable" :name="item.kind" :label="item.label" :size="LEGEND_ICON_SIZE" />{{ item.label }} ×{{ item.count }}
            </span>
            <span v-if="!consumableLegend.length">{{ strings.stateHistoryNoConsumables }}</span>
          </div>
        </div>
      </div>

      <div ref="surface" class="history-chart__surface">
        <svg
          class="history-chart__plot"
          :viewBox="`0 0 ${SVG_WIDTH} ${SVG_HEIGHT}`"
          role="slider"
          tabindex="0"
          :aria-label="strings.stateHistorySeekLabel"
          :aria-description="strings.stateHistorySeekA11yHint"
          :aria-valuemin="timeStart"
          :aria-valuemax="timeEnd"
          :aria-valuenow="props.currentTime"
          :aria-valuetext="currentTimeText"
          @pointerdown="startScrub"
          @pointermove="continueScrub"
          @pointerup="endScrub"
          @pointercancel="endScrub"
          @keydown="seekByKeyboard"
        >
          <defs>
            <linearGradient id="historyHpFill" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stop-color="#77c9b4" stop-opacity=".26" />
              <stop offset="100%" stop-color="#77c9b4" stop-opacity=".02" />
            </linearGradient>
          </defs>
          <line v-for="y in [PLOT_TOP, plotCentreY, PLOT_BOTTOM]" :key="`grid-${y}`" :x1="PLOT_LEFT" :y1="y" :x2="PLOT_RIGHT" :y2="y" class="chart-grid" />
          <line v-for="time in chartTimes" :key="`time-${time}`" :x1="chartX(time)" :y1="PLOT_TOP" :x2="chartX(time)" :y2="PLOT_BOTTOM" class="chart-grid chart-grid--vertical" />
          <line :x1="PLOT_LEFT" :y1="PLOT_TOP" :x2="PLOT_LEFT" :y2="PLOT_BOTTOM" class="chart-axis chart-axis--hp" />
          <line :x1="PLOT_RIGHT" :y1="PLOT_TOP" :x2="PLOT_RIGHT" :y2="PLOT_BOTTOM" class="chart-axis chart-axis--speed" />

          <path v-for="segment in hpSegments" :key="`hp-area-${segment.id}`" :d="segment.area" class="chart-area chart-area--hp" />
          <path v-for="segment in hpSegments" :key="`hp-line-${segment.id}`" :d="segment.line" class="chart-line chart-line--hp" />
          <path v-for="segment in maxHpSegments" :key="`max-hp-${segment.id}`" :d="segment.line" class="chart-line chart-line--max-hp" />
          <path v-for="segment in speedSegments" :key="`speed-${segment.id}`" :d="segment.line" class="chart-line chart-line--speed" />

          <!-- D23.S1／S4：真实消耗品种类、起火与进水数量区间叠在主图底部；不补空槽、不跨未知窗。 -->
          <g class="history-state-bands" role="group" :aria-label="strings.historyLaneGroup">
            <g v-for="band in statusBands" :key="band.key" class="history-state-band" :class="{ 'history-state-band--unknown': band.unknown }" :aria-label="`${band.label}${band.unknown ? ` · ${strings.historyLaneNotRecorded}` : ''}`">
              <title>{{ band.label }}<template v-if="band.unknown"> · {{ strings.historyLaneNotRecorded }}</template></title>
              <rect class="history-state-band__track" :x="PLOT_LEFT" :y="band.y" :width="CHART_WIDTH" :height="band.height" :style="{ '--band-color': band.color }" />
              <text v-if="band.unknown" class="history-state-band__empty" :x="PLOT_LEFT + 4" :y="band.y + band.height / 2 + 3">{{ strings.historyLaneNotRecorded }}</text>
              <g v-for="interval in band.intervals" :key="interval.key">
                <rect class="history-state-band__interval" :x="laneIntervalX(interval).x" :y="band.y" :width="laneIntervalX(interval).width" :height="band.height" :fill="interval.color">
                  <title>{{ interval.title }}</title>
                </rect>
                <text v-if="interval.count !== undefined" class="history-state-band__count" :x="laneIntervalX(interval).x + laneIntervalX(interval).width / 2" :y="band.y + band.height / 2 + 3" text-anchor="middle">×{{ interval.count }}<title>{{ interval.title }}</title></text>
              </g>
            </g>
          </g>

          <!-- D20.S2／D22.S2：纵轴单位与内容标识保留；孤立的「时间（分:秒）」轴标题已去掉。 -->
          <text class="chart-axis-title" :x="20" :y="plotCentreY" text-anchor="middle" :transform="`rotate(-90 20 ${plotCentreY})`">{{ strings.historyAxisHp }}</text>
          <text class="chart-axis-title" :x="SVG_WIDTH - 18" :y="plotCentreY" text-anchor="middle" :transform="`rotate(90 ${SVG_WIDTH - 18} ${plotCentreY})`">{{ strings.historyAxisSpeed }}</text>

          <text :x="PLOT_LEFT - 8" :y="PLOT_TOP - 4" text-anchor="end">{{ hpScaleMaximum > 0 ? hpScaleMaximum.toLocaleString('zh-CN') : '—' }}</text>
          <text :x="PLOT_LEFT - 8" :y="PLOT_BOTTOM + 3" text-anchor="end">0</text>
          <text :x="PLOT_RIGHT + 8" :y="PLOT_TOP - 4">{{ speedMaximumLabel }}</text>
          <text :x="PLOT_RIGHT + 8" :y="PLOT_BOTTOM + 3">{{ speedMinimumLabel }}</text>
          <text :x="(PLOT_LEFT + PLOT_RIGHT) / 2" :y="plotCentreY - 8" text-anchor="middle" class="chart-empty" v-if="!hasHpSamples">{{ strings.stateHistoryHp }} · {{ unavailable }}</text>
          <text :x="(PLOT_LEFT + PLOT_RIGHT) / 2" :y="plotCentreY + 10" text-anchor="middle" class="chart-empty" v-if="!speedSamples.length">{{ strings.stateHistorySpeed }} · {{ unavailable }}</text>

        </svg>

        <span class="history-chart__shared-cursor" :style="{ left: sharedCursorX }" aria-hidden="true" />
        <!-- D25.4：每条状态带左端（图外留白区）放同一图标，与带垂直中心对齐；
             图标是肉眼可辨的对应标记，title／aria 只作补充。 -->
        <div v-if="statusBands.length" class="history-band-marks">
          <span
            v-for="band in statusBands"
            :key="`band-mark-${band.key}`"
            class="history-band-mark"
            :style="bandMarkStyle(band)"
          >
            <StatusStateIcon v-if="band.key === 'state-fire'" kind="fire" :label="band.label" :size="bandMetrics.iconSize" />
            <StatusStateIcon v-else-if="band.key === 'state-flood'" kind="flood" :label="band.label" :size="bandMetrics.iconSize" />
            <IconGlyph v-else :kind="band.iconKind" :name="band.iconName" :label="band.label" :size="bandMetrics.iconSize" />
          </span>
        </div>
      </div>

      <div class="timeline-axis" aria-hidden="true">
        <span v-for="(time, index) in chartTimes" :key="time" :class="{ 'is-middle': index === 1, 'is-end': index === 2 }">{{ formatReplayTime(time) }}</span>
      </div>
      <p class="history-chart__seek-hint" :title="strings.stateHistorySeekA11yHint">{{ strings.stateHistorySeekHint }}</p>
    </div>
  </section>
</template>

<style scoped>
.state-history {
  --history-ink: #e0eaec;
  --history-muted: #96acb3;
  --history-border: rgba(192, 216, 222, .13);
  --history-hp: #77c9b4;
  --history-speed: #83afe0;
  color: var(--history-ink);
  border: 1px solid var(--history-border);
  background: #132a34;
}

.state-history__head { display: flex; align-items: center; justify-content: space-between; gap: 16px; padding: 17px 19px 14px; border-bottom: 1px solid var(--history-border); }
.state-history__eyebrow { margin: 0 0 3px; color: #a0b5bb; font-size: .76rem; letter-spacing: .08em; }
.state-history__head h2 { margin: 0; font-size: 1.18rem; letter-spacing: -.02em; }
.state-history__head-meta { display: grid; justify-items: end; gap: 3px; min-width: 0; }
.state-history__ship { max-width: 100%; overflow-wrap: anywhere; color: #c7d4d7; font-size: .88rem; text-align: right; }
.state-history__time { color: #e5cc83; font: .76rem ui-monospace, Consolas, monospace; font-variant-numeric: tabular-nums; }
.history-timeline { padding: 15px 18px 13px; }
.history-chart__surface { position: relative; container-type: inline-size; }
.history-chart__title { display: flex; align-items: baseline; justify-content: space-between; gap: 12px; }
.history-chart__heading { min-width: 0; }
.history-chart__title b { color: #dfe9e5; font-size: .93rem; }
.history-chart__title > span { flex: 0 0 auto; color: var(--history-muted); font-size: .72rem; }
.history-chart__legend { display: flex; flex-wrap: wrap; gap: 7px 15px; margin-top: 7px; }
.history-chart__legend span { display: inline-flex; align-items: center; gap: 6px; color: #b0c2c2; font-size: .75rem; }
.history-chart__legend--consumables { margin-top: 5px; }
.history-chart__legend-title { color: #8fa6ad !important; }
.history-legend-icon { flex: 0 0 auto; }
.chart-key { display: inline-block; width: 16px; height: 3px; border-radius: 4px; }
.chart-key--hp { background: var(--history-hp); box-shadow: 0 0 0 3px rgba(119, 201, 180, .12); }
.chart-key--max-hp { width: 8px; height: 8px; border: 1px solid #f1cf83; border-radius: 50%; background: transparent; }
.chart-key--speed { height: 0; border-top: 2px dashed var(--history-speed); }
.chart-key--consumable { width: 10px; height: 10px; border-radius: 2px; opacity: .55; }
.chart-key--fire { background: #d1765e; }
.chart-key--flood { background: #68a3c9; }
.history-chart__plot { position: relative; z-index: 1; display: block; width: 100%; height: auto; overflow: visible; border-radius: 2px; touch-action: pan-y; cursor: ew-resize; outline: none; -webkit-user-select: none; user-select: none; }
.history-chart__plot:focus-visible { outline: 2px solid #e5cc83; outline-offset: 3px; }
.history-chart__plot text { fill: #a8bbc0; font: 10px ui-monospace, Consolas, monospace; font-variant-numeric: tabular-nums; pointer-events: none; }
.history-chart__plot text.chart-axis-title { fill: #c3d3d6; font: 11px var(--sans, sans-serif); }
.history-chart__plot .chart-empty { fill: #b7c8c4; font-size: 11px; }
.chart-grid { stroke: rgba(190, 215, 220, .13); stroke-width: 1; }
.chart-grid--vertical { stroke-dasharray: 2 5; }
.chart-axis { stroke-width: 1.3; }
.chart-axis--hp { stroke: rgba(119, 201, 180, .68); }
.chart-axis--speed { stroke: rgba(131, 175, 224, .68); }
.chart-area--hp { fill: url(#historyHpFill); opacity: .72; }
.chart-line { fill: none; stroke-linecap: round; stroke-linejoin: round; vector-effect: non-scaling-stroke; }
.chart-line--hp { stroke: var(--history-hp); stroke-width: 2.3; }
.chart-line--max-hp { stroke: #f1cf83; stroke-width: 1.2; stroke-dasharray: 2 4; opacity: .75; }
.chart-line--speed { stroke: var(--history-speed); stroke-width: 1.8; stroke-dasharray: 5 3; }
.history-state-band__track { fill: color-mix(in srgb, var(--band-color) 8%, transparent); stroke: color-mix(in srgb, var(--band-color) 22%, transparent); stroke-width: .5; }
.history-state-band__interval { opacity: .38; }
.history-state-band__count { fill: #f4f1e7; font: 8px var(--sans); font-weight: 700; paint-order: stroke; stroke: #10242d; stroke-linejoin: round; stroke-width: 2.5px; pointer-events: none; }
.history-state-band__empty { fill: #8fa4a6; font: 8px var(--sans); }
.history-chart__shared-cursor { position: absolute; z-index: 2; top: 0; bottom: 0; width: 1px; background: rgba(232, 206, 131, .9); box-shadow: 0 0 4px rgba(232, 206, 131, .35); pointer-events: none; }
/* D25.4：状态带图标层与 SVG 等比同尺寸；图标本身可悬停读名称，但不拦截绘图区拖动。 */
.history-band-marks { position: absolute; z-index: 3; inset: 0; pointer-events: none; }
.history-band-mark { position: absolute; display: grid; place-items: center; transform: translateY(-50%); pointer-events: auto; }
.timeline-axis { display: flex; justify-content: space-between; margin: 9px 7.88% 0; padding-top: 6px; border-top: 1px solid rgba(185, 211, 216, .22); color: #91a8ad; font: .7rem ui-monospace, Consolas, monospace; font-variant-numeric: tabular-nums; }
.timeline-axis .is-middle { transform: translateX(-50%); }
.timeline-axis .is-end { transform: translateX(50%); }
.history-chart__seek-hint { margin: 8px 0 0; color: #829b9e; font-size: .7rem; text-align: right; }

@media (max-width: 680px) {
  .state-history__head { align-items: flex-start; padding: 14px 13px 12px; }
  .state-history__head h2 { font-size: 1.04rem; }
  .history-timeline { padding: 13px 10px 11px; }
  .history-chart__title { align-items: flex-start; }
  .history-chart__legend { gap: 6px 10px; }
  .history-chart__legend span { font-size: .72rem; }
}
</style>
