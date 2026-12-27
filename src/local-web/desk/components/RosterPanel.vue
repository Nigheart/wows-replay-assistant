<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type { QuerySnapshot, ReplayDataset, RosterEntry } from '../domain/types'
import { formatReplayTime } from '../domain/history'
import { hpPercent, orderShipsByClass, shipTierLabel } from '../domain/deskPresentation'
import { useAssetResolver } from '../domain/assets/resolver'
import { GENERIC_HULL_PATH, GENERIC_HULL_VIEWBOX } from '../domain/shipSilhouette'
import { presentShipClass, strings } from '../strings'
import { ownEntry } from '../ownEntry'
import IconGlyph from './IconGlyph.vue'

/**
 * 舰队名单（D22.R1—R6）。
 *
 * - R1：双方血量在折叠与展开态都用舰影填色表达，缺舰影时回退为水平条并保留精确读数。
 * - R2：位置状态不再作为可见行，移入悬停；行内只保留「被敌方点亮」的金色 `!`，
 *       未知状态不显示 `!`，悬停文案明确写出未知。
 * - R3：D35 起悬停只保留身份、状态与简洁 HP 读数，不再附 HP 上限来源、采样时刻或时间说明。
 * - R4：同一模式内每行等高，行高按名单区实际高度换算；长名在展开态换行完整显示，
 *       折叠态截断并以悬停补全。
 * - R5：舰级列固定等宽，`★` 与其他等级数字对齐。
 * - R6：折叠态双方同窗（尽量 24 舰），展开态单方 12 舰；展开时滚轮整页切换阵营，
 *       并提供我方／敌方按钮支持非滚轮操作。
 */
const props = defineProps<{
  dataset: ReplayDataset
  snapshot: QuerySnapshot
  selectedObjectIds: string[]
}>()

const emit = defineEmits<{ select: [objectId: string] }>()

const snapshotById = computed(() => new Map(props.snapshot.ships.map((item) => [item.objectId, item])))

// Class order is fixed for the replay; sinking changes styling only.
const baseGroups = computed(() => [
  { key: 'friendly', label: strings.friendly, entries: orderShipsByClass(props.dataset.roster.filter((entry) => entry.team === 'friendly')) },
  { key: 'enemy', label: strings.enemy, entries: orderShipsByClass(props.dataset.roster.filter((entry) => entry.team === 'enemy')) },
  { key: 'unknown', label: strings.unknownTeam, entries: orderShipsByClass(props.dataset.roster.filter((entry) => entry.team === 'unknown')) },
].filter((group) => group.entries.length))

/** D22.R6：收起＝双方同窗；展开＝单方 12 舰。 */
const rosterMode = ref<'compact' | 'expanded'>('compact')
const activeTeam = ref<'friendly' | 'enemy'>('friendly')
const teamSwitchAvailable = computed(() => baseGroups.value.some((group) => group.key === 'friendly') && baseGroups.value.some((group) => group.key === 'enemy'))
const visibleGroups = computed(() => rosterMode.value === 'expanded'
  ? baseGroups.value.filter((group) => group.key === activeTeam.value)
  : baseGroups.value)

const panel = ref<HTMLElement | null>(null)
const panelHeight = ref(0)
/** D22.R4：固定件（工具条＋全部分组标题）的真实高度；未量到前用常量兜底。 */
const measuredFixedHeight = ref(0)
let panelObserver: ResizeObserver | undefined

/**
 * 量测名单区固定件真实占用。
 *
 * 展开态的分组标题会因舰种图标换行而高于 min-height（本机 1920 实测 62px，
 * 而常量按 34px 估算），只按常量算行预算会让最后一行连同精确 HP 被面板裁掉。
 * 因此行预算改按真实高度计算；列宽变化会改变图标换行数，需在尺寸变化时重量。
 */
function measureFixedHeight(): void {
  const node = panel.value
  if (!node) return
  let sum = 0
  for (const part of node.querySelectorAll<HTMLElement>('.roster-toolbar, .roster-group__title')) sum += part.offsetHeight
  if (sum !== measuredFixedHeight.value) measuredFixedHeight.value = sum
}

onMounted(() => {
  if (!panel.value) return
  panelHeight.value = panel.value.clientHeight
  void nextTick(measureFixedHeight)
  panelObserver = new ResizeObserver((entries) => {
    const entry = entries[0]
    if (entry) panelHeight.value = entry.contentRect.height
    void nextTick(measureFixedHeight)
  })
  panelObserver.observe(panel.value)
})
onBeforeUnmount(() => panelObserver?.disconnect())

// 收起／展开会显隐分组标题里的图标行，切换阵营与数据变化会改变标题里的图标数：
// 这些都不改变面板自身尺寸，ResizeObserver 不会触发，需要主动重量。
watch([rosterMode, activeTeam, () => props.dataset.roster.length], () => { void nextTick(measureFixedHeight) })

/** 名单区固定件的常量兜底值（仅首帧未量到真实高度时使用）。 */
const TOOLBAR_HEIGHT = 34
const GROUP_TITLE_HEIGHT = 34
const rowCount = computed(() => rosterMode.value === 'expanded' ? 12 : Math.max(props.dataset.roster.length, 24))
/** D22.R4：同一模式内每行等高，按名单区实际高度换算；只做上下限约束，不写死跨视口像素。 */
const rowHeight = computed(() => {
  const fallbackFixed = TOOLBAR_HEIGHT + visibleGroups.value.length * GROUP_TITLE_HEIGHT
  const fixed = measuredFixedHeight.value > 0 ? measuredFixedHeight.value : fallbackFixed
  const available = Math.max(0, (panelHeight.value || 480) - fixed)
  const raw = available / Math.max(rowCount.value, 1)
  // 展开态下限按「两行身份（单行截断，13px/12px）＋内边距」与
  // 「舰影＋精确 HP 小字」两者较大者估定；长名不再换行，故不会把行撑高。
  const minimum = rosterMode.value === 'expanded' ? 40 : 34
  const maximum = rosterMode.value === 'expanded' ? 120 : 56
  // 向下取整，保证 24／12 行与分组标题不会溢出名单区。
  return Math.floor(Math.max(minimum, Math.min(raw, maximum)))
})
const panelStyle = computed(() => ({ '--roster-row-h': `${rowHeight.value}px` }))

let wheelLockAt = 0
/** D22.R6：展开态滚一下整页切阵营；同一手势 450ms 内只切一次。 */
function onWheel(event: WheelEvent): void {
  if (rosterMode.value !== 'expanded' || !teamSwitchAvailable.value) return
  if (Math.abs(event.deltaY) < 6) return
  const now = Date.now()
  if (now - wheelLockAt < 450) return
  wheelLockAt = now
  activeTeam.value = activeTeam.value === 'friendly' ? 'enemy' : 'friendly'
  event.preventDefault()
}

function jumpToTeam(team:'friendly'|'enemy') {
  const root=panel.value
  if(!root)return
  const group=root.querySelector<HTMLElement>('.roster-group--'+team)
  if(group)root.scrollTop+=group.getBoundingClientRect().top-root.getBoundingClientRect().top-(root.querySelector('.roster-toolbar')?.clientHeight??34)
}

function toggleMode(): void {
  if(panel.value)panel.value.scrollTop=0
  rosterMode.value = rosterMode.value === 'compact' ? 'expanded' : 'compact'
  if (rosterMode.value === 'expanded' && !visibleGroups.value.length) activeTeam.value = 'friendly'
}

function stateLabel(state: string, team: string): string {
  const labels: Record<string, string> = {
    // D30：我方位置可知说"已记录"，敌舰可见说"当前可见"，不把两者混成"点亮"。
    observed: team === 'friendly' ? strings.positionRecorded : strings.currentlyVisible,
    minimap_visible: strings.minimapObserved,
    interpolated: strings.interpolatedPosition,
    last_known: strings.lastKnown,
    never_observed: strings.neverObserved,
    dead: strings.sunk,
    unknown: strings.unknownStatus,
  }
  return ownEntry(labels, state) ?? strings.unknownStatus
}

function valueLabel(value: number | undefined): string {
  return value === undefined ? strings.missingMeasurement : new Intl.NumberFormat('zh-CN', { maximumFractionDigits: 0 }).format(value)
}

function hpDescription(current: number | undefined, maximum: number | undefined): string {
  return `${valueLabel(current)} / ${valueLabel(maximum)} ${strings.hp}`
}

function lastObservedLabel(seconds: number | undefined): string {
  return seconds === undefined ? strings.missingMeasurement : formatReplayTime(seconds)
}

function positionDetail(entry: RosterEntry): string {
  const position = snapshotById.value.get(entry.objectId)?.position
  const label = stateLabel(position?.state ?? 'unknown', entry.team)
  if (position?.lastObservedSeconds === undefined) return label
  return `${label} · ${strings.positionLastObservedAt} ${lastObservedLabel(position.lastObservedSeconds)}`
}

function teammateDetection(entry: RosterEntry): 'detected' | 'not_detected' | 'unknown' | undefined {
  if (entry.team !== 'friendly' || entry.isOwnShip) return undefined
  if (!['available', 'partial'].includes(props.dataset.visibilityCapability.availability)) return 'unknown'
  const status = snapshotById.value.get(entry.objectId)?.detections
    .find((sample) => sample.scope === 'opposing_team_detection_reasons')?.status
  return status === 'detected' || status === 'not_detected' ? status : 'unknown'
}

function teammateDetectionLabel(entry: RosterEntry): string | undefined {
  const status = teammateDetection(entry)
  if (status === 'detected') return strings.teammateDetected
  if (status === 'not_detected') return strings.teammateNotDetected
  if (status === 'unknown') return strings.teammateDetectionUnknown
  return undefined
}

/** D22.R2／D35：位置状态移入悬停；unknown 也明确写出未知，不在行内显示 `!`。
 *  悬停只保留身份、状态与简洁 HP 读数，不再附 HP 上限来源／采样时刻说明。 */
function rowTitle(entry: RosterEntry): string {
  const parts = [
    entry.playerName || strings.playerUnknown,
    entry.shipName || strings.shipNameUnknown,
    presentShipClass(entry.shipClass),
    positionDetail(entry),
    hpDescription(hpAt(entry), maxHpAt(entry)),
  ]
  const detection = teammateDetectionLabel(entry)
  if (detection) parts.push(detection)
  return parts.filter(Boolean).join(' · ')
}

/** D20.R1：可选舰级文案；缺失返回 undefined（不显示、不补 0）。 */
function tierLabel(entry: RosterEntry): string | undefined {
  const n=entry.shipTier
  return !entry.isSupership && n && n>0 && n<=10 ? 'ⅠⅡⅢⅣⅤⅥⅦⅧⅨⅩ'[n-1] : shipTierLabel(n, entry.isSupership)
}

const assets = useAssetResolver()

function hullSrc(entry: RosterEntry): string | undefined {
  return assets.resolve('silhouette', entry.shipAssetKey)?.src
}

/**
 * D22.R1：舰影既作血量底形，也承担填色比例。
 *
 * 官方舰影不可用、或图片 URL 存在但加载失败时，回退到与 OwnHullGauge 相同的
 * **通用自绘舰影**（不新画外形、不退回普通 HP 条）；未知血量保留未知纹理与精确 aria。
 */
function hullStyle(entry: RosterEntry): Record<string, string> | undefined {
  const src = hullSrc(entry)
  return src ? { '--roster-hull-image': `url("${src}")` } : undefined
}

const failedHullAssets = ref(new Set<string>())

function hullAvailable(entry: RosterEntry): boolean {
  return !!hullSrc(entry) && !failedHullAssets.value.has(entry.objectId)
}

/**
 * D26 TP10.6：舰影实际加载结果同步给导入包（private）资源汇总。
 *
 * 官方／本地上下文没有该句柄，行为不变；行级失败集合仍按 objectId 去重。
 */
function markHullLoaded(): void {
  assets.privateAssets?.markAttempted('silhouette')
}

function markHullFailed(objectId: string): void {
  assets.privateAssets?.markFailed('silhouette')
  if (failedHullAssets.value.has(objectId)) return
  const next = new Set(failedHullAssets.value)
  next.add(objectId)
  failedHullAssets.value = next
}

function rowId(entry: RosterEntry): string {
  return entry.objectId.replace(/[^A-Za-z0-9_-]/g, '')
}

function hullClipId(entry: RosterEntry): string {
  return `roster-hull-clip-${rowId(entry)}`
}

function hullUnknownId(entry: RosterEntry): string {
  return `roster-hull-unknown-${rowId(entry)}`
}

function hpAt(entry: RosterEntry): number | undefined {
  return snapshotById.value.get(entry.objectId)?.hp?.value
}

function maxHpAt(entry: RosterEntry): number | undefined {
  return snapshotById.value.get(entry.objectId)?.maxHp?.value
}

function hpPct(entry: RosterEntry): number | undefined {
  return hpPercent(hpAt(entry), maxHpAt(entry))
}
</script>

<template>
  <div ref="panel" class="roster-panel" :class="`roster-panel--${rosterMode}`" :style="panelStyle" @wheel="onWheel">
    <div class="roster-toolbar" role="group" :aria-label="strings.rosterModeGroup">
      <button type="button" class="roster-toolbar__toggle" :aria-pressed="rosterMode === 'expanded'" @click="toggleMode">
        {{ rosterMode === 'expanded' ? strings.rosterCollapse : strings.rosterExpand }}
      </button>
      <div v-if="rosterMode==='compact' && teamSwitchAvailable" class="roster-toolbar__teams jumps">
        <button type="button" @click="jumpToTeam('friendly')">我方</button>
        <button type="button" @click="jumpToTeam('enemy')">敌方</button>
      </div>
      <div v-if="rosterMode === 'expanded' && teamSwitchAvailable" class="roster-toolbar__teams" role="group" :aria-label="strings.rosterTeamSwitch">
        <button type="button" :class="{ 'is-active': activeTeam === 'friendly' }" :aria-pressed="activeTeam === 'friendly'" @click="activeTeam = 'friendly'">{{ strings.friendly }}</button>
        <button type="button" :class="{ 'is-active': activeTeam === 'enemy' }" :aria-pressed="activeTeam === 'enemy'" @click="activeTeam = 'enemy'">{{ strings.enemy }}</button>
      </div>
    </div>
    <section v-for="group in visibleGroups" :key="group.key" class="roster-group" :class="'roster-group--'+group.key" :aria-label="group.label">
      <h3 class="roster-group__title">
        <span class="roster-group__label">{{ group.label }}<small>{{ String(group.entries.length).padStart(2, '0') }}</small></span>
        <span class="roster-group__ships" :class="`roster-group__ships--${group.key}`" :aria-label="`${group.label} · ${strings.rosterShipClasses}`">
          <IconGlyph
            v-for="entry in group.entries"
            :key="entry.objectId"
            class="roster-group__ship-icon"
            :class="{ 'roster-group__ship-icon--dead': snapshotById.get(entry.objectId)?.position.state === 'dead' }"
            kind="class"
            :name="entry.shipClass"
            :label="presentShipClass(entry.shipClass)"
            :size="18"
            :tint="entry.team === 'enemy' ? 'var(--enemy)' : 'var(--friendly)'"
          />
        </span>
      </h3>
      <button
        v-for="entry in group.entries"
        :key="entry.objectId"
        class="roster-row"
        :class="[`roster-row--${entry.team}`, { 'roster-row--selected': selectedObjectIds.includes(entry.objectId), 'roster-row--own': entry.isOwnShip, 'roster-row--dead': snapshotById.get(entry.objectId)?.position.state === 'dead' }]"
        type="button"
        :aria-label="rowTitle(entry)"
        :title="rowTitle(entry)"
        :aria-pressed="selectedObjectIds.includes(entry.objectId)"
        @click="emit('select', entry.objectId)"
      >
        <span class="roster-row__class">
          <!-- D20.R1：舰级在舰种图标前；缺失不显示、不补 0；D22.R5 固定等宽，★ 与数字对齐。 -->
          <span v-if="tierLabel(entry)" class="roster-row__tier" :class="{ 'roster-row__tier--supership': entry.isSupership === true }" :aria-label="tierLabel(entry)" :title="tierLabel(entry)">{{ tierLabel(entry) }}</span>
          <IconGlyph class="roster-class-icon" kind="class" :name="entry.shipClass" :label="presentShipClass(entry.shipClass)" :size="22" :tint="entry.team === 'enemy' ? 'var(--enemy)' : 'var(--friendly)'" />
        </span>
        <span class="roster-row__identity">
          <b>{{ entry.playerName || strings.playerUnknown }}<i v-if="entry.isOwnShip">{{ strings.ownShip }}</i></b>
          <span class="roster-row__ship">
            <span class="roster-row__ship-name">{{ entry.shipName || strings.shipNameUnknown }}</span>

          </span>
        </span>
                    <b
              class="roster-row__detection-mark"
              :class="{ 'roster-row__detection-mark--on': teammateDetection(entry) === 'detected' }"
              :title="teammateDetection(entry) === 'detected' ? teammateDetectionLabel(entry) : undefined"
              aria-hidden="true"
            >!</b>
        <span class="roster-row__hp" :class="{ 'roster-row__hp--unknown': hpPct(entry) === undefined }">
          <!-- D22.R1：所有血量以舰影表达。官方舰影可用时用其遮罩填色；不可用或加载失败时
               复用 OwnHullGauge 的通用自绘舰影，不退回普通 HP 条。 -->
          <span
            v-if="hullAvailable(entry)"
            class="roster-row__hull roster-row__hull--official"
            :class="{ 'roster-row__hull--unknown': hpPct(entry) === undefined }"
            :style="hullStyle(entry)"
            role="meter"
            :aria-label="hpDescription(hpAt(entry), maxHpAt(entry))"
            :aria-valuemin="0"
            :aria-valuemax="maxHpAt(entry)"
            :aria-valuenow="hpAt(entry)"
            :aria-valuetext="hpDescription(hpAt(entry), maxHpAt(entry))"
          ><i v-if="hpPct(entry) !== undefined" :style="{ width: `${hpPct(entry)}%` }" /><img class="roster-row__hull-probe" :src="hullSrc(entry)" alt="" aria-hidden="true" @load="markHullLoaded" @error="markHullFailed(entry.objectId)" /></span>
          <span v-else class="roster-row__hull">{{ hpPct(entry) == null ? "—" : Math.round(hpPct(entry)!)+"%" }}</span>
          <small v-if="rosterMode === 'expanded'" class="roster-row__hp-reading">{{ valueLabel(hpAt(entry)) }} / {{ valueLabel(maxHpAt(entry)) }}</small>
        </span>
      </button>
    </section>
    <p v-if="!dataset.roster.length" class="panel-empty">{{ strings.noPlayers }}</p>
  </div>
</template>
